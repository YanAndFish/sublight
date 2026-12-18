//! A command that outlives its snapshot runs under a CLI subtask, as the upstream server runs it: a
//! Subagent call in the root names the subtask, the harness's reads of the command go into the
//! subtask, and the Subagent call's result closes it. The client shows the command as monitored by
//! an agent while the subtask is open. The harness keeps nothing between requests: whether a subtask
//! is open, and what a request does about it, follow from the history the request carries.

use std::time::SystemTime;

use api::message::Message as Kind;
use api::message::tool_call::Tool;
use api::message::tool_call::subagent::Metadata;
use api::message::tool_call_result::Result as Outcome;
use api::read_shell_command_output_result::Result as Read;
use api::run_shell_command_result::Result as Ran;
use serde::{Deserialize, Serialize};
use warp_multi_agent_api as api;

use crate::server_data::{self, Cli, CliMode, ServerData};
use crate::turn::NewInput;
use crate::wait::{self, Hop};
use crate::{tool_results, tools, transcript};

/// How long the client lets a command run before it returns a snapshot instead of the result.
const SNAPSHOT_AFTER_MS: u64 = 2_000;

/// The subtask that watches a command: the root's Subagent call that no result answers yet.
pub(crate) struct CommandSession {
    /// The protocol `tool_call_id` of the root's Subagent call.
    pub(crate) call_id: String,
    pub(crate) subtask_id: String,
    /// The id of the command's block.
    pub(crate) command_id: String,
    pub(crate) cli: Cli,
    /// The subtask's messages, the inputs written back to it included.
    pub(crate) history: Vec<api::Message>,
}

impl CommandSession {
    /// The subtask that a marked Subagent call of `root` holds open, with its history from
    /// `subtasks`.
    pub(crate) fn find(root: &[api::Message], subtasks: Vec<api::Task>) -> Option<Self> {
        let answered = tool_results::answered(root);
        let (call_id, subtask_id, command_id, cli) = root.iter().rev().find_map(|message| {
            let Some(Kind::ToolCall(call)) = &message.message else {
                return None;
            };
            let Some(Tool::Subagent(subagent)) = &call.tool else {
                return None;
            };
            let Some(Metadata::Cli(watched)) = &subagent.metadata else {
                return None;
            };
            if answered.contains(call.tool_call_id.as_str()) {
                return None;
            }
            let cli = ServerData::read(&message.server_message_data).cli?;
            Some((
                call.tool_call_id.clone(),
                subagent.task_id.clone(),
                watched.command_id.clone(),
                cli,
            ))
        })?;
        let history = subtasks
            .into_iter()
            .find(|task| task.id == subtask_id)
            .map(|task| task.messages)
            .unwrap_or_default();
        Some(Self {
            call_id,
            subtask_id,
            command_id,
            cli,
            history,
        })
    }

    /// Whether `item` goes to the subtask: a result of one of its calls, or a prompt the client
    /// recorded under it.
    pub(crate) fn takes(&self, item: &NewInput) -> bool {
        match item {
            NewInput::UserQuery(query) => is_for_cli(query),
            NewInput::ToolCallResult { tool_call_id, .. } => {
                call_message(&self.history, tool_call_id).is_some()
            }
        }
    }

    /// The Subagent call's result that closes the subtask, with the command as `ending` says.
    /// `root` is the root's history, which holds the command's `run_shell_command` call.
    pub(crate) fn close(&self, root: &[api::Message], ending: &Ending) -> Payload {
        let arguments = call_message(root, &self.cli.for_call)
            .and_then(|call| ServerData::read(&call.server_message_data).model_call)
            .map(|model_call| model_call.arguments)
            .unwrap_or_default();
        let first = root.iter().find(|message| {
            matches!(&message.message, Some(Kind::ToolCallResult(result))
                if result.tool_call_id == self.cli.for_call)
        });
        let last = self
            .history
            .iter()
            .rev()
            .find(|message| matches!(message.message, Some(Kind::ToolCallResult(_))));
        Payload {
            v: 1,
            outcome: ending.outcome(),
            result: tools::closed_text(
                &arguments,
                outcome(first),
                &self.command_id,
                ending,
                transcript::between(first, last),
            ),
            summary: String::new(),
            user_messages: self.user_messages(),
        }
    }

    /// What the user said in the subtask, in order.
    fn user_messages(&self) -> Vec<String> {
        self.history
            .iter()
            .filter_map(|message| {
                let Some(Kind::UserQuery(query)) = &message.message else {
                    return None;
                };
                Some(query.query.clone())
            })
            .collect()
    }
}

/// What a request brings, as the decision reads it.
pub(crate) enum Input<'a> {
    New(&'a [NewInput]),
    Resume,
}

/// What one request does about a command that runs on.
pub(crate) enum Decision {
    /// Call the main model on the root's history.
    CallModel,
    /// Open a subtask that waits for the command a `run_shell_command` call left running.
    Open(Opening),
    /// Send a read of the command in the open subtask.
    Read(Hop),
    /// Close the subtask, then call the main model. The root's inputs follow the close.
    Close(Ending),
    /// Hand the subtask to its subagent, the command still running as this snapshot shows.
    HandToSubagent(api::LongRunningShellCommandSnapshot),
    /// Write the inputs back and do nothing else.
    Nothing,
}

/// What a new subtask starts from.
pub(crate) struct Opening {
    pub(crate) command_id: String,
    pub(crate) cli: Cli,
    /// The subtask's first read.
    pub(crate) read: Hop,
}

/// What the subtask saw of its command when it closed.
pub(crate) enum Ending {
    /// The command ended, as the read that saw it end returned.
    Ended(api::ShellCommandFinished),
    /// The read found no such command or could not read it; `None` when it returned no result.
    Gone(Option<api::ShellCommandError>),
    /// The command still ran, as this snapshot shows.
    LeftRunning(api::LongRunningShellCommandSnapshot),
    /// The subtask closed without seeing how the command came out.
    Unseen,
}

impl Ending {
    fn outcome(&self) -> PayloadOutcome {
        match self {
            Self::Ended(_) => PayloadOutcome::Ended,
            Self::Gone(_) => PayloadOutcome::Gone,
            Self::LeftRunning(_) => PayloadOutcome::LeftRunning,
            Self::Unseen => PayloadOutcome::Unseen,
        }
    }
}

/// The Subagent call's result: what the root needs of the subtask once it is closed, since a
/// closed subtask no longer travels with the requests.
#[derive(Serialize, Deserialize)]
pub(crate) struct Payload {
    pub(crate) v: u32,
    pub(crate) outcome: PayloadOutcome,
    /// What the main model reads for the command, rendered once, as the subtask closed.
    pub(crate) result: String,
    /// What the subagent said as it closed the subtask; empty without one.
    #[serde(default)]
    pub(crate) summary: String,
    /// What the user said in the subtask, in order.
    #[serde(default)]
    pub(crate) user_messages: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PayloadOutcome {
    Ended,
    Gone,
    LeftRunning,
    Unseen,
}

impl Payload {
    /// The payload `text` holds, or `None` when the harness did not write it.
    pub(crate) fn read(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("the payload holds only strings and integers")
    }
}

/// What the request does, given the root's history, the subtask open in it, the new input and the
/// tools the client declared. A subtask opens only where the client can run its read.
///
/// With a subtask open: a read that saw the command end, or found it gone, closes the subtask. A
/// prompt the client recorded under the root means the command is no longer watched, and closes
/// it. A read that comes back still running waits on while the wait lasts; once it is up, or after
/// the user spoke in the subtask, the subagent takes over. A prompt to the subtask asks for a fresh
/// look at the command, and so does a resume, which waits on if the wait is not up.
pub(crate) fn decide(
    root: &[api::Message],
    session: Option<&CommandSession>,
    input: Input,
    now: SystemTime,
    supported_tools: &[i32],
) -> Decision {
    let now_ms = server_data::to_millis(now);
    let declares = |tool: api::ToolType| supported_tools.contains(&(tool as i32));
    let can_read = declares(api::ToolType::ReadShellCommandOutput);
    let Some(session) = session else {
        let Input::New(items) = input else {
            return Decision::CallModel;
        };
        return match opening(root, items, now_ms) {
            Some(opening) if can_read && declares(api::ToolType::Subagent) => {
                Decision::Open(opening)
            }
            Some(_) | None => Decision::CallModel,
        };
    };
    let read = |hop: Hop| {
        if can_read {
            Decision::Read(hop)
        } else {
            log::debug!("Closing a command's subtask: the client no longer declares its read");
            Decision::Close(Ending::Unseen)
        }
    };
    let deadline_ms = session.cli.deadline_ms;
    let items = match input {
        Input::Resume => {
            return read(
                wait::next(deadline_ms, now_ms)
                    .unwrap_or_else(|| wait::at_once(deadline_ms, now_ms)),
            );
        }
        Input::New(items) => items,
    };
    let to_subtask = items.iter().any(|item| match item {
        NewInput::UserQuery(query) => is_for_cli(query),
        NewInput::ToolCallResult { .. } => false,
    });
    let to_root = items.iter().any(|item| match item {
        NewInput::UserQuery(query) => !is_for_cli(query),
        NewInput::ToolCallResult { .. } => false,
    });
    let seen = first_results(&session.history, items)
        .into_iter()
        .find_map(|(call, outcome)| Some((call, seen(outcome)?)));
    let running = match seen {
        Some((_, Seen::Over(ending))) => return Decision::Close(ending),
        Some((call, Seen::Running(snapshot))) => Some((call, snapshot)),
        None => None,
    };
    if to_root {
        log::debug!("Closing a command's subtask on a prompt the client recorded under the root");
        return Decision::Close(Ending::Unseen);
    }
    if let Some((call, snapshot)) = running {
        if to_subtask || !session.user_messages().is_empty() {
            return Decision::HandToSubagent(snapshot.clone());
        }
        let hop = ServerData::read(&call.server_message_data)
            .wait
            .filter(|wait| !wait::came_back_early(wait, now_ms))
            .and_then(|wait| wait::next(wait.deadline_ms, now_ms));
        return match hop {
            Some(hop) => read(hop),
            None => Decision::HandToSubagent(snapshot.clone()),
        };
    }
    if to_subtask {
        return read(wait::at_once(deadline_ms, now_ms));
    }
    Decision::Nothing
}

/// The subtask to open for a `run_shell_command` call of the model that came back still running,
/// for the first time, in a request without a prompt: a prompt goes to the model with the snapshot.
fn opening(root: &[api::Message], items: &[NewInput], now_ms: u64) -> Option<Opening> {
    if items
        .iter()
        .any(|item| matches!(item, NewInput::UserQuery(_)))
    {
        return None;
    }
    first_results(root, items)
        .into_iter()
        .find_map(|(call, outcome)| {
            let Outcome::RunShellCommand(ran) = outcome else {
                return None;
            };
            let Some(Ran::LongRunningCommandSnapshot(snapshot)) = &ran.result else {
                return None;
            };
            let Some(Kind::ToolCall(api::message::ToolCall {
                tool_call_id,
                tool: Some(Tool::RunShellCommand(run)),
            })) = &call.message
            else {
                return None;
            };
            let model_call = ServerData::read(&call.server_message_data).model_call?;
            if snapshot.command_id.is_empty() {
                return None;
            }
            // The wait starts when the first snapshot arrives, not when the call was sent: the call
            // may have waited on its confirmation card for minutes.
            let expected = tools::expected_duration(&model_call.arguments);
            let deadline_ms =
                now_ms.saturating_add(u64::try_from(expected.as_millis()).unwrap_or(u64::MAX));
            let command = if ran.command.is_empty() {
                run.command.clone()
            } else {
                ran.command.clone()
            };
            Some(Opening {
                command_id: snapshot.command_id.clone(),
                cli: Cli {
                    for_call: tool_call_id.clone(),
                    mode: CliMode::Wait,
                    command,
                    task: String::new(),
                    expected_seconds: tools::expected_seconds(&model_call.arguments),
                    started_ms: now_ms.saturating_sub(SNAPSHOT_AFTER_MS),
                    deadline_ms,
                },
                read: wait::next(deadline_ms, now_ms)?,
            })
        })
}

/// What a result of one of the subtask's reads says of the command.
enum Seen<'a> {
    Running(&'a api::LongRunningShellCommandSnapshot),
    Over(Ending),
}

/// `None` for a read the client cancelled, which saw nothing: what comes with the cancel decides.
fn seen(outcome: &Outcome) -> Option<Seen<'_>> {
    let read = match outcome {
        Outcome::ReadShellCommandOutput(read) => read,
        Outcome::Cancel(()) => return None,
        _ => {
            log::debug!("A call of a command's subtask has a result that is no read");
            return Some(Seen::Over(Ending::Unseen));
        }
    };
    Some(match &read.result {
        Some(Read::LongRunningCommandSnapshot(snapshot)) => Seen::Running(snapshot),
        Some(Read::CommandFinished(finished)) => Seen::Over(Ending::Ended(finished.clone())),
        Some(Read::Error(error)) => Seen::Over(Ending::Gone(Some(*error))),
        None => Seen::Over(Ending::Gone(None)),
    })
}

/// The results among `items` that answer a call in `history` that nothing answered before, each
/// with the message of its call. A later result of a call moves nothing: only the first one is ever
/// read.
fn first_results<'a>(
    history: &'a [api::Message],
    items: &'a [NewInput],
) -> Vec<(&'a api::Message, &'a Outcome)> {
    let mut answered = tool_results::answered(history);
    items
        .iter()
        .filter_map(|item| {
            let NewInput::ToolCallResult {
                tool_call_id,
                result,
            } = item
            else {
                return None;
            };
            if !answered.insert(tool_call_id.as_str()) {
                return None;
            }
            Some((call_message(history, tool_call_id)?, result.as_ref()))
        })
        .collect()
}

fn call_message<'a>(history: &'a [api::Message], tool_call_id: &str) -> Option<&'a api::Message> {
    history.iter().find(|message| {
        matches!(&message.message, Some(Kind::ToolCall(call)) if call.tool_call_id == tool_call_id)
    })
}

fn outcome(result: Option<&api::Message>) -> Option<&Outcome> {
    let Some(Kind::ToolCallResult(result)) = &result?.message else {
        return None;
    };
    result.result.as_ref()
}

/// Whether the client recorded `query` under the subtask: it names the CLI agent then.
fn is_for_cli(query: &api::request::input::UserQuery) -> bool {
    query.intended_agent() == api::AgentType::Cli
}
