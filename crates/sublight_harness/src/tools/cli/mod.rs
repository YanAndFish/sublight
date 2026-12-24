//! The tools of the subagent that looks after a command running under a CLI subtask. They act on
//! that command alone, so no call names it: the harness addresses each action to the subtask's
//! command. Each tool lives in a file of its own and is listed in [`TOOLS`].

mod finish;
mod hand_over_to_user;
mod press_keys;
mod read_output;
mod state;
mod write;

use std::collections::HashMap;

use api::message::Message as Kind;
use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use api::{LongRunningShellCommandSnapshot, ShellCommandError, ShellCommandFinished};
use serde_json::{Map, Value};
use state::HANDED_BACK;
pub(crate) use state::{Timers, state_text, task_text, unmarked_output};
use warp_multi_agent_api as api;

use super::{
    CANCELLED, CUT_OFF, Cause, Rejected, arguments_object, command_results, unknown_tool,
    unusable_arguments,
};
use crate::chat_completions::wire::{FinishReason, ToolDefinition};
use crate::server_data::{ModelCall, ServerData};

pub(crate) struct CliTool {
    pub(crate) name: &'static str,
    /// The tool the client declares among the CLI agent's tools for this one to be offered; `None`
    /// for one the harness carries out itself.
    declared_as: Option<api::ToolType>,
    description: &'static str,
    /// The JSON schema of the arguments.
    parameters: fn() -> Value,
    /// What a call with these arguments does to the command with the given id, or what is wrong
    /// with them.
    parse: fn(&Map<String, Value>, &str) -> Result<Step, String>,
}

/// What a call of the subagent does.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// The client acts on the command.
    Act(Box<Action>),
    /// The subagent stops looking after the command, which runs on, and reports this summary.
    Finish(String),
}

const TOOLS: &[CliTool] = &[
    write::WRITE_LINE,
    write::WRITE_TEXT,
    press_keys::TOOL,
    read_output::TOOL,
    hand_over_to_user::TOOL,
    finish::TOOL,
];

/// The tools whose calls send input to the command.
const WRITES: [&str; 3] = [
    write::WRITE_LINE.name,
    write::WRITE_TEXT.name,
    press_keys::TOOL.name,
];

/// The most writes the main agent reads of, and the most characters of each one's argument.
const MAX_LISTED_WRITES: usize = 20;
const MAX_LISTED_CHARS: usize = 200;

/// Whether a client that declares `cli_agent_tools` for the CLI agent lets the subagent read its
/// command's output, without which it cannot look after the command.
pub(crate) fn can_read(cli_agent_tools: &[i32]) -> bool {
    cli_agent_tools.contains(&(api::ToolType::ReadShellCommandOutput as i32))
}

/// The tools a client that declares `cli_agent_tools` offers the subagent, in a fixed order.
pub(crate) fn offered(cli_agent_tools: &[i32]) -> Vec<&'static CliTool> {
    TOOLS
        .iter()
        .filter(|tool| {
            tool.declared_as
                .is_none_or(|declared| cli_agent_tools.contains(&(declared as i32)))
        })
        .collect()
}

pub(crate) fn definitions(offered: &[&CliTool]) -> Vec<ToolDefinition> {
    offered
        .iter()
        .map(|tool| ToolDefinition {
            name: tool.name,
            description: tool.description,
            parameters: (tool.parameters)(),
        })
        .collect()
}

/// What the one call of a round does to the command `command_id`; otherwise, when the round holds
/// more than one call or its call cannot run, what the model reads for each call. Each call acts on
/// the terminal and has to see what the one before it did, so a round holds one.
pub(crate) fn check(
    offered: &[&CliTool],
    calls: &[ModelCall],
    finish_reason: Option<FinishReason>,
    command_id: &str,
) -> Result<Step, Rejected> {
    let unusable = |texts| Rejected {
        texts,
        cause: Cause::UnusableCalls,
    };
    let [call] = calls else {
        let text = format!(
            "Not run: this response held {} tool calls, and a response may hold only one. None of \
             them ran. Send one call per response: each call acts on the terminal and has to see \
             what the one before it did.",
            calls.len()
        );
        return Err(unusable(vec![text; calls.len()]));
    };
    if finish_reason == Some(FinishReason::Length) {
        return Err(unusable(vec![CUT_OFF.to_owned()]));
    }
    let Some(tool) = offered.iter().find(|tool| tool.name == call.name) else {
        let names: Vec<_> = offered.iter().map(|tool| tool.name).collect();
        return Err(unusable(vec![unknown_tool(&call.name, &names)]));
    };
    let arguments = arguments_object(&call.arguments).map_err(|text| unusable(vec![text]))?;
    (tool.parse)(&arguments, command_id)
        .map_err(|problem| unusable(vec![unusable_arguments(&problem)]))
}

/// What a result of a read, a write or a hand-over says of the command.
pub(crate) enum CommandState<'a> {
    Running(&'a LongRunningShellCommandSnapshot),
    Ended(&'a ShellCommandFinished),
    /// The client found no such command, or could not read it; `None` for a result that says
    /// neither.
    Gone(Option<&'a ShellCommandError>),
}

/// What `outcome` says of the command, or `None` for a result of another kind.
pub(crate) fn command_state(outcome: &Outcome) -> Option<CommandState<'_>> {
    use api::read_shell_command_output_result::Result as Read;
    use api::transfer_shell_command_control_to_user_result::Result as HandedOver;
    use api::write_to_long_running_shell_command_result::Result as Written;
    Some(match outcome {
        Outcome::ReadShellCommandOutput(read) => match &read.result {
            Some(Read::LongRunningCommandSnapshot(snapshot)) => CommandState::Running(snapshot),
            Some(Read::CommandFinished(finished)) => CommandState::Ended(finished),
            Some(Read::Error(error)) => CommandState::Gone(Some(error)),
            None => CommandState::Gone(None),
        },
        Outcome::WriteToLongRunningShellCommand(write) => match &write.result {
            Some(Written::LongRunningCommandSnapshot(snapshot)) => CommandState::Running(snapshot),
            Some(Written::CommandFinished(finished)) => CommandState::Ended(finished),
            Some(Written::Error(error)) => CommandState::Gone(Some(error)),
            None => CommandState::Gone(None),
        },
        Outcome::TransferShellCommandControlToUser(transfer) => match &transfer.result {
            Some(HandedOver::LongRunningCommandSnapshot(snapshot)) => {
                CommandState::Running(snapshot)
            }
            Some(HandedOver::CommandFinished(finished)) => CommandState::Ended(finished),
            Some(HandedOver::Error(error)) => CommandState::Gone(Some(error)),
            None => CommandState::Gone(None),
        },
        _ => return None,
    })
}

/// The text the model reads for `outcome`, the result of the subagent's `call`. `state` writes the
/// text of the snapshot the result holds. A hand-over the user ended reads as such, followed by the
/// command's state unless `read_follows`: a read of the harness shows the state before the
/// subagent's next output.
pub(crate) fn result_text(
    call: &ModelCall,
    outcome: Option<&Outcome>,
    state: impl FnOnce(&LongRunningShellCommandSnapshot) -> String,
    read_follows: bool,
) -> String {
    let outcome = match outcome {
        None | Some(Outcome::Cancel(())) => return CANCELLED.to_owned(),
        Some(Outcome::DeniedByHook(denied)) => {
            return format!(
                "A hook denied the call before it ran. The reason it gave: {}",
                denied.reason
            );
        }
        Some(outcome) => outcome,
    };
    match command_state(outcome) {
        Some(CommandState::Running(_))
            if call.name == hand_over_to_user::TOOL.name && read_follows =>
        {
            HANDED_BACK.to_owned()
        }
        Some(CommandState::Running(snapshot)) if call.name == hand_over_to_user::TOOL.name => {
            format!("{HANDED_BACK}\n\n{}", state(snapshot))
        }
        Some(CommandState::Running(snapshot)) => state(snapshot),
        Some(CommandState::Ended(finished)) => {
            format!(
                "The command has ended.\n{}",
                command_results::finished(finished)
            )
        }
        Some(CommandState::Gone(_)) => {
            "The terminal no longer has the command, or could not read it.".to_owned()
        }
        None => {
            log::debug!(
                "A `{}` call of a subagent has a result of another tool",
                call.name
            );
            "The call returned a result that cannot be shown.".to_owned()
        }
    }
}

/// The input the subagent sent the command, for the main agent: each call in the subtask's
/// `history` whose write reached the command, in order, with its argument; `None` when none did.
pub(crate) fn sent_input(history: &[api::Message]) -> Option<String> {
    let mut results: HashMap<&str, &Outcome> = HashMap::new();
    for message in history {
        if let Some(Kind::ToolCallResult(result)) = &message.message
            && let Some(outcome) = &result.result
        {
            results.entry(&result.tool_call_id).or_insert(outcome);
        }
    }
    let lines: Vec<_> = history
        .iter()
        .filter_map(|message| {
            let Some(Kind::ToolCall(call)) = &message.message else {
                return None;
            };
            let model_call = ServerData::read(&message.server_message_data).model_call?;
            let outcome = results.get(call.tool_call_id.as_str())?;
            let reached = WRITES.contains(&model_call.name.as_str())
                && matches!(
                    command_state(outcome),
                    Some(CommandState::Running(_) | CommandState::Ended(_))
                );
            reached.then(|| written(&model_call))
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut text = "Input sent to the command while it ran, in order:".to_owned();
    for line in lines.iter().take(MAX_LISTED_WRITES) {
        text.push_str(&format!("\n- {line}"));
    }
    if lines.len() > MAX_LISTED_WRITES {
        text.push_str(&format!("\n- and {} more", lines.len() - MAX_LISTED_WRITES));
    }
    Some(text)
}

/// A write as the main agent reads it: the tool's name and its one argument as JSON, cut short.
fn written(call: &ModelCall) -> String {
    let argument = serde_json::from_str::<Map<String, Value>>(&call.arguments)
        .ok()
        .and_then(|arguments| arguments.into_iter().next())
        .map_or(Value::Null, |(_, value)| value)
        .to_string();
    match argument.char_indices().nth(MAX_LISTED_CHARS) {
        Some((cut, _)) => format!("{} {}…", call.name, &argument[..cut]),
        None => format!("{} {argument}", call.name),
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
