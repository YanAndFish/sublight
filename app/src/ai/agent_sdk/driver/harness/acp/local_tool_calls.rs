//! Rewrites the local agent's tool call notifications on their way from its stdout to the
//! connection, so the conversation sees each call announced once, complete.
//!
//! OpenCode announces a call before it knows the call's input: the announcement's title is the
//! tool's name and its `rawInput` is empty. The input follows on the next update, and an edit's diff
//! only with its permission request or its completion. The conversation takes a call's
//! announcement as what the call is and cannot redraw it well (a command is assumed to only grow,
//! an edit announced without its diff is replaced by a second call). So an announcement is held
//! until its input is known (for an edit, its diff), then sent once with everything known so far.
//! A `write` that completed is given the diff it never sends: the file it created.

use std::collections::{HashMap, HashSet};

use futures::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use futures::stream::TryStreamExt as _;
use serde_json::{Value, json};

use super::super::protocol::METHOD_REQUEST_PERMISSION;

const METHOD_SESSION_UPDATE: &str = "session/update";

/// `agent_stdout` with its tool call announcements held until they are complete.
pub(super) fn announce_complete_tool_calls(
    agent_stdout: impl AsyncRead + Send + Unpin + 'static,
) -> impl AsyncRead + Send + Unpin + 'static {
    let mut announcer = ToolCallAnnouncer::default();
    BufReader::new(agent_stdout)
        .lines()
        .map_ok(move |line| {
            announcer
                .rewrite(&line)
                .into_iter()
                .flat_map(|line| [line, "\n".to_owned()])
                .collect::<String>()
                .into_bytes()
        })
        .into_async_read()
}

/// The rewriting, one line of the agent's output at a time.
#[derive(Default)]
pub(super) struct ToolCallAnnouncer {
    /// Announcements not yet sent, by tool call id: the agent's notification with every later
    /// update to the call merged into it.
    held: HashMap<String, Value>,
    /// Calls announced and not yet finished, whose later notifications pass through.
    announced: HashSet<String>,
}

impl ToolCallAnnouncer {
    /// The lines to deliver in place of `line`, in order.
    pub(super) fn rewrite(&mut self, line: &str) -> Vec<String> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return vec![line.to_owned()];
        };
        match message.get("method").and_then(Value::as_str) {
            Some(METHOD_SESSION_UPDATE) => self.on_update(line, message),
            Some(METHOD_REQUEST_PERMISSION) => {
                let mut lines = Vec::new();
                let call = &message["params"]["toolCall"];
                if let Some(id) = tool_call_id(call)
                    && let Some(held) = self.held.get_mut(&id)
                {
                    // The request's own `pending` would set back a call already in progress.
                    merge_call(held, call, &["status"]);
                    lines.extend(self.announce_if_complete(&id, false));
                }
                lines.push(line.to_owned());
                lines
            }
            Some(_) => vec![line.to_owned()],
            None => {
                // The answer to `session/prompt` ends the turn. A call still held never got its
                // input, so the agent never ran it.
                if message.pointer("/result/stopReason").is_some() {
                    self.held.clear();
                    self.announced.clear();
                }
                vec![line.to_owned()]
            }
        }
    }

    fn on_update(&mut self, line: &str, message: Value) -> Vec<String> {
        let update = &message["params"]["update"];
        let Some(id) = tool_call_id(update) else {
            return vec![line.to_owned()];
        };
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("tool_call")
                if !self.announced.contains(&id)
                    && !is_finished(update)
                    && update.get("kind").and_then(Value::as_str) != Some("think") =>
            {
                self.held.insert(id, message.clone());
                Vec::new()
            }
            Some("tool_call_update") if self.held.contains_key(&id) => {
                let input_arrived = update.get("rawInput").is_some_and(|input| !input.is_null());
                if let Some(held) = self.held.get_mut(&id) {
                    merge_call(held, update, &[]);
                }
                self.announce_if_complete(&id, input_arrived)
            }
            _ => {
                if is_finished(update) {
                    self.announced.remove(&id);
                }
                vec![line.to_owned()]
            }
        }
    }

    /// Sends the call held under `id` if it is complete: finished, or for an edit its diff known,
    /// or for any other call its input. `input_arrived` says the latest update carried the input.
    fn announce_if_complete(&mut self, id: &str, input_arrived: bool) -> Vec<String> {
        let Some(held) = self.held.get(id) else {
            return Vec::new();
        };
        let call = &held["params"]["update"];
        let finished = is_finished(call);
        let complete = if finished {
            true
        } else if call.get("kind").and_then(Value::as_str) == Some("edit") {
            has_diff(call)
        } else {
            input_arrived
        };
        if !complete {
            return Vec::new();
        }
        let Some(mut message) = self.held.remove(id) else {
            return Vec::new();
        };
        if !finished {
            self.announced.insert(id.to_owned());
        }
        if let Some(call) = message.pointer_mut("/params/update") {
            call["sessionUpdate"] = json!("tool_call");
            add_created_file_diff(call);
        }
        vec![message.to_string()]
    }
}

fn tool_call_id(call: &Value) -> Option<String> {
    call.get("toolCallId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn is_finished(call: &Value) -> bool {
    matches!(
        call.get("status").and_then(Value::as_str),
        Some("completed" | "failed")
    )
}

fn has_diff(call: &Value) -> bool {
    call.get("content")
        .and_then(Value::as_array)
        .is_some_and(|content| {
            content
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str) == Some("diff"))
        })
}

/// Copies the fields `from` sets onto the call announced in `held`, except `skip`.
fn merge_call(held: &mut Value, from: &Value, skip: &[&str]) {
    let (Some(target), Some(from)) = (
        held.pointer_mut("/params/update")
            .and_then(Value::as_object_mut),
        from.as_object(),
    ) else {
        return;
    };
    for (key, value) in from {
        if !value.is_null() && key != "sessionUpdate" && !skip.contains(&key.as_str()) {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Gives a successful edit-kind call that wrote a whole file but reported no diff (OpenCode's
/// `write`) a diff creating that file at the absolute path the agent located it at.
fn add_created_file_diff(call: &mut Value) {
    let wrote_file = call.get("kind").and_then(Value::as_str) == Some("edit")
        && call.get("status").and_then(Value::as_str) == Some("completed")
        && !has_diff(call);
    let path = call.pointer("/locations/0/path").and_then(Value::as_str);
    let text = call.pointer("/rawInput/content").and_then(Value::as_str);
    let (true, Some(path), Some(text)) = (wrote_file, path, text) else {
        return;
    };
    let diff = json!({ "type": "diff", "path": path, "newText": text });
    match call.get_mut("content").and_then(Value::as_array_mut) {
        Some(content) => content.push(diff),
        None => call["content"] = json!([diff]),
    }
}

#[cfg(test)]
#[path = "local_tool_calls_tests.rs"]
mod tests;
