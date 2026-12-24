//! `read_command_output`: reads the output of a command that `run_shell_command` left running,
//! through the client's `ReadShellCommandOutput` action.

use api::message::tool_call::read_shell_command_output::Delay;
use api::message::tool_call::{ReadShellCommandOutput, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::read_shell_command_output_result::Result as Read;
use api::shell_command_error::Type as ReadError;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{Tool, command_results, only_arguments};

pub(super) const TOOL: Tool = Tool {
    name: "read_command_output",
    declared_as: api::ToolType::ReadShellCommandOutput,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result,
};

const DESCRIPTION: &str = "Reads the output of a command that was still running when \
`run_shell_command` returned, and waits for it to end.

Usage:
- `command_id` is the id on the `Command id:` line of the result that said the command was still \
running.
- Leave out `wait_seconds` to wait until the command ends, for up to 120 seconds. If it is still \
running then, you get its output so far and can call this tool again to keep waiting.
- `wait_seconds: 0` returns the output so far at once. Any other number waits up to that many \
seconds, 120 at most, and returns as soon as the command ends.
- Once the command has ended, the result gives its exit code and output.
- This tool cannot send input to the command.";

const ARGUMENTS: [&str; 2] = ["command_id", "wait_seconds"];

/// The longest a read waits: the client waits no longer, whatever it is asked.
const MAX_WAIT_SECONDS: u64 = 120;

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command_id": {
                "type": "string",
                "description": "The id from the `Command id:` line of the result that said the \
                                command was still running."
            },
            "wait_seconds": {
                "type": "integer",
                "minimum": 0,
                "description": "Leave out to wait until the command ends, up to 120 seconds. 0 \
                                returns at once; any other number waits up to that many seconds \
                                (120 at most), less if the command ends sooner."
            }
        },
        "required": ["command_id"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let command_id = match arguments.get("command_id") {
        Some(Value::String(id)) if !id.trim().is_empty() => id.clone(),
        Some(_) => return Err("`command_id` must be a non-empty string".to_owned()),
        None => return Err("`command_id` is missing".to_owned()),
    };
    Ok(Action::ReadShellCommandOutput(ReadShellCommandOutput {
        command_id,
        delay: Some(delay(arguments)?),
    }))
}

/// How long a read with the argument `wait_seconds` waits: until the command ends when it is left
/// out, at most [`MAX_WAIT_SECONDS`] otherwise.
pub(super) fn delay(arguments: &Map<String, Value>) -> Result<Delay, String> {
    // The client reads a negative wait as unsigned, which waits the full 120 seconds.
    match arguments.get("wait_seconds") {
        None | Some(Value::Null) => Ok(Delay::OnCompletion(())),
        Some(Value::Number(seconds)) => match seconds.as_u64() {
            Some(seconds) => Ok(Delay::Duration(prost_types::Duration {
                seconds: seconds.min(MAX_WAIT_SECONDS) as i64,
                nanos: 0,
            })),
            None => Err(invalid_wait()),
        },
        Some(_) => Err(invalid_wait()),
    }
}

fn invalid_wait() -> String {
    "`wait_seconds` must be a whole number of seconds, 0 or more. Leave it out to wait until the \
     command ends"
        .to_owned()
}

fn render(outcome: &Outcome, arguments: &Map<String, Value>) -> Option<String> {
    let Outcome::ReadShellCommandOutput(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Read::CommandFinished(finished)) => command_results::finished(finished),
        Some(Read::LongRunningCommandSnapshot(snapshot)) => {
            command_results::still_running(snapshot)
        }
        Some(Read::Error(error)) => match error.r#type {
            Some(ReadError::CommandNotFound(())) => {
                let id = match command_id(arguments) {
                    Some(id) => format!(" `{id}`"),
                    None => String::new(),
                };
                format!(
                    "Error: no command in this terminal has the id{id}. Check that the id is \
                     copied exactly from the `Command id:` line of the result that gave it. Do \
                     not read this id again."
                )
            }
            None => "Error: the command's output could not be read.".to_owned(),
        },
        None => "Error: the read returned no result.".to_owned(),
    })
}

/// A read without a result was cancelled by a follow-up or lost in a restart, which look the same
/// in the history: after a restart the command is gone, after a follow-up it may still run.
fn no_result(arguments: &Map<String, Value>) -> String {
    let (read, check) = match command_id(arguments) {
        Some(id) => (
            format!("The read of command `{id}`"),
            format!("`read_command_output` with `command_id` `{id}` and `wait_seconds` 0"),
        ),
        None => (
            "The read".to_owned(),
            "`read_command_output` and `wait_seconds` 0".to_owned(),
        ),
    };
    format!(
        "{read} was cancelled before it returned a result, for example because the user sent a \
         new message or the app restarted. The command may still be running, or it may have \
         ended. Check with {check} before you assume either."
    )
}

fn command_id(arguments: &Map<String, Value>) -> Option<&str> {
    arguments
        .get("command_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
}

#[cfg(test)]
#[path = "read_command_output_tests.rs"]
mod tests;
