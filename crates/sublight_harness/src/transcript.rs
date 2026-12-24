//! Rebuilds the model input from stored task messages alone. Nothing else feeds it, so a restored
//! conversation rebuilds the same input.

use std::collections::{HashMap, HashSet};
use std::mem;
use std::time::{Duration, SystemTime};

use api::message::Message as Kind;
use api::message::tool_call_result::Result as Outcome;
use serde_json::Value;
use warp_multi_agent_api as api;

use crate::chat_completions::wire::{
    ChatMessage, Image, PART_SEPARATOR, Reasoning, ReasoningField, ToolCall, UserContent,
};
use crate::command_session::Payload;
use crate::server_data::{ModelCall, ServerData};
use crate::{prompt, tools};

/// The name a rejected call goes back under when the model's own name is one that strict
/// endpoints refuse in a request.
const PLACEHOLDER_NAME: &str = "invalid_tool_name";

/// The model input for `history`: the system message, then user and assistant messages in turn.
/// An assistant message holds a round's text and tool calls; one `tool` message per call follows
/// it, in call order, carrying the call's first result wherever that sits in the history. A `tool`
/// message holds only text, so the images the results of a round return follow its `tool` messages
/// in a user message of their own. The reads the harness sent to wait for a command are no calls
/// of their own: the command's call carries the first result of the wait's last read instead. A
/// command that ran under a subtask carries the text its closed subtask left, and what the user
/// said in the subtask follows the round's `tool` messages in a user message; the Subagent call
/// and its subtask never show. Texts a request stored as separate messages join with a blank line,
/// as the client shows them apart. The input ends with a user message or with `tool` messages.
///
/// The input of a request's first model call repeats that of the previous request's first model
/// call, less a closing cut-off reminder, and may add to the end of the last message it repeats: a
/// query after a failed turn joins the failed turn's user message, and a resumed answer joins the
/// answer it continues. The input of a later model call of a request, which adds a rejected round
/// or leaves out the images, is not repeated: the rejected round is withdrawn from the task, and
/// the task keeps the images.
///
/// Calls stored without the model's own call, by another engine or an older version, are left out
/// together with their results.
pub(crate) fn chat_messages(system_prompt: String, history: &[api::Message]) -> Vec<ChatMessage> {
    let mut results: HashMap<&str, &api::Message> = HashMap::new();
    // The last read of each wait in the root, by the command call it waited for.
    let mut last_reads: HashMap<String, &str> = HashMap::new();
    // The Subagent call that ran each command under a subtask, by the command's call.
    let mut subagents: HashMap<String, &str> = HashMap::new();
    for message in history {
        if let Some(Kind::ToolCallResult(result)) = &message.message {
            results.entry(&result.tool_call_id).or_insert(message);
        } else if let Some(Kind::ToolCall(call)) = &message.message {
            let data = ServerData::read(&message.server_message_data);
            if let Some(wait) = data.wait {
                last_reads.insert(wait.for_call, &call.tool_call_id);
            }
            if let Some(cli) = data.cli {
                subagents.insert(cli.for_call, &call.tool_call_id);
            }
        }
    }
    let mut walk = Walk {
        messages: vec![ChatMessage::System {
            content: system_prompt,
        }],
        pending_results: Vec::new(),
        pending_images: Vec::new(),
        pending_notes: Vec::new(),
    };
    // The request whose output the last assistant message holds, while nothing else followed it.
    let mut assistant_request: Option<&str> = None;
    // The request whose calls the last assistant message holds.
    let mut calls_request: Option<&str> = None;
    let mut reasoning: Option<RoundReasoning> = None;
    let mut called = HashSet::new();
    let mut skipped = 0;
    for message in history {
        let Some(kind) = &message.message else {
            skipped += 1;
            continue;
        };
        match kind {
            Kind::UserQuery(query) => {
                assistant_request = None;
                calls_request = None;
                reasoning = None;
                if let Some(environment) =
                    query.context.as_ref().and_then(prompt::environment_message)
                {
                    walk.push(ChatMessage::User {
                        content: environment.into(),
                    });
                }
                walk.push(ChatMessage::User {
                    content: prompt::query_message(query),
                });
            }
            Kind::AgentOutput(output) if output.text.is_empty() => {}
            Kind::AgentOutput(output) => match (assistant_request, walk.messages.last_mut()) {
                (
                    Some(request_id),
                    Some(ChatMessage::Assistant {
                        content,
                        tool_calls,
                        ..
                    }),
                ) if request_id == message.request_id && tool_calls.is_empty() => {
                    join(content, &output.text);
                }
                _ => {
                    walk.push(ChatMessage::assistant(output.text.clone()));
                    assistant_request = Some(&message.request_id);
                    calls_request = None;
                }
            },
            Kind::AgentReasoning(agent_reasoning) => {
                let field = ServerData::read(&message.server_message_data)
                    .reasoning_field
                    .as_deref()
                    .and_then(ReasoningField::parse);
                match &mut reasoning {
                    Some(round) if round.request_id == message.request_id => {
                        round.text.push_str(PART_SEPARATOR);
                        round.text.push_str(&agent_reasoning.reasoning);
                    }
                    _ => {
                        reasoning = Some(RoundReasoning {
                            request_id: &message.request_id,
                            field,
                            text: agent_reasoning.reasoning.clone(),
                        });
                    }
                }
            }
            Kind::ToolCall(call) => {
                let data = ServerData::read(&message.server_message_data);
                let Some(model_call) = data.model_call else {
                    if data.wait.is_some() || data.cli.is_some() {
                        called.insert(call.tool_call_id.as_str());
                    } else {
                        skipped += 1;
                    }
                    continue;
                };
                let result = results.get(call.tool_call_id.as_str()).copied();
                let closed = subagents
                    .get(&call.tool_call_id)
                    .and_then(|subagent| results.get(subagent))
                    .and_then(|closing| closed_payload(closing));
                let mut said = Vec::new();
                let text = match (closed, last_reads.get(&call.tool_call_id)) {
                    (Some(payload), _) => {
                        said = payload.user_messages;
                        match payload.summary.as_str() {
                            "" => payload.result,
                            summary => format!("{}\n\n{summary}", payload.result),
                        }
                    }
                    (None, Some(read)) => {
                        let read = results.get(read).copied();
                        tools::waited_text(
                            &model_call,
                            outcome(result),
                            outcome(read),
                            between(result, read),
                        )
                    }
                    (None, None) => tools::result_text(&model_call, outcome(result)),
                };
                let images = tools::result_images(&model_call, outcome(result));
                let round_reasoning = reasoning
                    .as_ref()
                    .filter(|round| round.request_id == message.request_id)
                    .and_then(RoundReasoning::to_wire);
                walk.add_call(
                    model_call,
                    text,
                    images,
                    round_reasoning,
                    calls_request == Some(&message.request_id),
                );
                if !said.is_empty() {
                    walk.pending_notes.push(prompt::said_while_running(&said));
                }
                called.insert(call.tool_call_id.as_str());
                calls_request = Some(&message.request_id);
                assistant_request = None;
            }
            // A result follows its call, which carries it into the input.
            Kind::ToolCallResult(result) => {
                if !called.contains(result.tool_call_id.as_str()) {
                    skipped += 1;
                }
            }
            Kind::ServerEvent(_)
            | Kind::SystemQuery(_)
            | Kind::UpdateTodos(_)
            | Kind::Summarization(_)
            | Kind::CodeReview(_)
            | Kind::UpdateReviewComments(_)
            | Kind::WebSearch(_)
            | Kind::WebFetch(_)
            | Kind::DebugOutput(_)
            | Kind::ArtifactEvent(_)
            | Kind::InvokeSkill(_)
            | Kind::MessagesReceivedFromAgents(_)
            | Kind::ModelUsed(_)
            | Kind::EventsFromAgents(_)
            | Kind::PassiveSuggestionResult(_)
            | Kind::OrchestrationConfigSnapshot(_)
            | Kind::RequestMetadata(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        log::debug!("Left {skipped} stored message(s) out of the model input");
    }
    alternate(walk.finish())
}

/// The model input of a round whose calls cannot run: the round's assistant message, then the
/// text the model reads for each call. Some servers parse the arguments of earlier calls and check
/// their names, and refuse the whole request over one that fails: arguments that are no JSON
/// object go back as `{}`, and a name outside `^[a-zA-Z0-9_-]{1,64}$` as [`PLACEHOLDER_NAME`].
/// The text for the call names what the model sent.
pub(crate) fn rejected_round(
    text: String,
    reasoning: Option<Reasoning>,
    calls: &[ModelCall],
    errors: Vec<String>,
) -> Vec<ChatMessage> {
    let tool_calls = calls
        .iter()
        .map(|call| ToolCall {
            id: call.id.clone(),
            name: if is_valid_name(&call.name) {
                call.name.clone()
            } else {
                PLACEHOLDER_NAME.to_owned()
            },
            arguments: match serde_json::from_str::<Value>(&call.arguments) {
                Ok(Value::Object(_)) => call.arguments.clone(),
                Ok(_) | Err(_) => "{}".to_owned(),
            },
        })
        .collect();
    let mut messages = vec![ChatMessage::Assistant {
        content: text,
        reasoning,
        tool_calls,
    }];
    messages.extend(
        calls
            .iter()
            .zip(errors)
            .map(|(call, error)| ChatMessage::Tool {
                tool_call_id: call.id.clone(),
                content: error,
            }),
    );
    messages
}

/// `messages` with [`prompt::IMAGE_NOT_ACCEPTED`] in place of each image, or `None` when they hold
/// no image.
pub(crate) fn without_images(messages: &[ChatMessage]) -> Option<Vec<ChatMessage>> {
    let has_images = messages.iter().any(|message| match message {
        ChatMessage::User { content } => content.has_images(),
        ChatMessage::System { .. } | ChatMessage::Assistant { .. } | ChatMessage::Tool { .. } => {
            false
        }
    });
    has_images.then(|| {
        messages
            .iter()
            .map(|message| match message {
                ChatMessage::User { content } => ChatMessage::User {
                    content: content.with_images_as(prompt::IMAGE_NOT_ACCEPTED),
                },
                ChatMessage::System { .. }
                | ChatMessage::Assistant { .. }
                | ChatMessage::Tool { .. } => message.clone(),
            })
            .collect()
    })
}

fn outcome(result: Option<&api::Message>) -> Option<&Outcome> {
    let Some(Kind::ToolCallResult(result)) = &result?.message else {
        return None;
    };
    result.result.as_ref()
}

/// What the Subagent result `closing` says its subtask left, when the harness wrote it.
fn closed_payload(closing: &api::Message) -> Option<Payload> {
    let Some(Outcome::Subagent(result)) = outcome(Some(closing)) else {
        return None;
    };
    Payload::read(&result.payload)
}

/// The time between two stored messages, when both carry a time and the later one is not earlier.
pub(crate) fn between(from: Option<&api::Message>, to: Option<&api::Message>) -> Option<Duration> {
    let time = |message: Option<&api::Message>| SystemTime::try_from(message?.timestamp?).ok();
    time(to)?.duration_since(time(from)?).ok()
}

fn is_valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// The reasoning a request's output holds so far.
struct RoundReasoning<'a> {
    request_id: &'a str,
    /// `None` when the stored message does not say which field the reasoning arrived in, so it
    /// cannot go back.
    field: Option<ReasoningField>,
    text: String,
}

impl RoundReasoning<'_> {
    fn to_wire(&self) -> Option<Reasoning> {
        Some(Reasoning {
            field: self.field?,
            text: self.text.clone(),
        })
    }
}

/// The model input as the history is walked.
struct Walk {
    messages: Vec<ChatMessage>,
    /// The `tool` messages owed to the calls of the last message.
    pending_results: Vec<ChatMessage>,
    /// The images the results of those calls return, each with the path of its file.
    pending_images: Vec<(String, Image)>,
    /// What the user said while those calls' commands ran under a subtask.
    pending_notes: Vec<UserContent>,
}

impl Walk {
    fn push(&mut self, message: ChatMessage) {
        self.close_round();
        self.messages.push(message);
    }

    /// Adds `call` to the last assistant message when it holds no calls yet, or holds those of the
    /// same request (`same_request`); otherwise to a new one. `result` is the text the model reads
    /// for the call, and `images` what it is shown with it.
    fn add_call(
        &mut self,
        call: ModelCall,
        result: String,
        images: Vec<(String, Image)>,
        round_reasoning: Option<Reasoning>,
        same_request: bool,
    ) {
        let result = ChatMessage::Tool {
            tool_call_id: call.id.clone(),
            content: result,
        };
        let wire = ToolCall {
            id: call.id,
            name: call.name,
            arguments: call.arguments,
        };
        if let Some(ChatMessage::Assistant {
            tool_calls,
            reasoning,
            ..
        }) = self.messages.last_mut()
            && (tool_calls.is_empty() || same_request)
        {
            tool_calls.push(wire);
            if reasoning.is_none() {
                *reasoning = round_reasoning;
            }
        } else {
            self.push(ChatMessage::Assistant {
                content: String::new(),
                reasoning: round_reasoning,
                tool_calls: vec![wire],
            });
        }
        self.pending_results.push(result);
        self.pending_images.extend(images);
    }

    fn finish(mut self) -> Vec<ChatMessage> {
        self.close_round();
        self.messages
    }

    fn close_round(&mut self) {
        self.messages.append(&mut self.pending_results);
        if !self.pending_images.is_empty() {
            self.messages.push(ChatMessage::User {
                content: prompt::images_message(mem::take(&mut self.pending_images)),
            });
        }
        self.messages.extend(
            self.pending_notes
                .drain(..)
                .map(|content| ChatMessage::User { content }),
        );
    }
}

/// Joins adjacent messages of one role and follows a closing assistant message with a user message.
/// Strict chat templates and some endpoints reject two user or two assistant messages in a row, or
/// an input that ends with the assistant's. `tool` messages are never joined, and an assistant
/// message before them keeps its calls to itself.
fn alternate(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut alternating = Vec::with_capacity(messages.len() + 1);
    for message in messages {
        match (alternating.last_mut(), message) {
            (Some(ChatMessage::User { content }), ChatMessage::User { content: part }) => {
                content.append(part);
            }
            (
                Some(ChatMessage::Assistant {
                    content,
                    reasoning,
                    tool_calls,
                }),
                ChatMessage::Assistant {
                    content: part,
                    reasoning: part_reasoning,
                    tool_calls: part_calls,
                },
            ) if tool_calls.is_empty() => {
                join(content, &part);
                *reasoning = part_reasoning;
                *tool_calls = part_calls;
            }
            (_, message) => alternating.push(message),
        }
    }
    // The client resumes a conversation after an error or after the user stopped an answer, so an
    // assistant message last is an answer that was cut off.
    if let Some(ChatMessage::Assistant { .. }) = alternating.last() {
        alternating.push(ChatMessage::User {
            content: prompt::CUT_OFF_REMINDER.to_owned().into(),
        });
    }
    alternating
}

fn join(content: &mut String, part: &str) {
    if !content.is_empty() && !part.is_empty() {
        content.push_str(PART_SEPARATOR);
    }
    content.push_str(part);
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
