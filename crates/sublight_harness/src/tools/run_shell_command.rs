//! `run_shell_command`: runs a command in the user's terminal session through the client's
//! `RunShellCommand` action.

use api::message::tool_call::run_shell_command::WaitUntilCompleteValue;
use api::message::tool_call::{RunShellCommand, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::permission_denied::Reason as DeniedBecause;
use api::run_shell_command_result::{Result as Ran, TerminalBusy};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::command_results::{self, COMMAND_ID_LINE};
use super::{Tool, only_arguments};

pub(super) const TOOL: Tool = Tool {
    name: "run_shell_command",
    declared_as: api::ToolType::RunShellCommand,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result,
};

const DESCRIPTION: &str = "Runs a shell command in the user's terminal and returns its exit code \
and output.

Usage:
- The command runs in the user's own shell session, the one their terminal shows. A `cd`, an \
exported variable or any other change to the shell stays in effect for later commands and for the \
user.
- The user may be asked to approve the command before it runs, and may edit it first.
- Never run a command that waits for input while it runs: password prompts, confirmation prompts, \
REPLs, editors or any other interactive program. You cannot write to a running command, so it \
would sit waiting. Pass the flags that make a command non-interactive, such as `--yes`.
- Avoid pagers: pass the flag that turns them off, such as `git --no-pager log`, or pipe the output \
to `cat`. Set `uses_pager` only for a command that would open a pager all the same. Its output is \
then piped through `cat`, and the exit code you get back is that of the pipe, not of the command.
- Give `expected_duration_seconds` for a command you expect to take longer than a few seconds, such \
as a build or a test run.
- A command still running after about 2 seconds comes back with its output so far and a command \
id. While it runs the terminal is busy and will not run another command: wait for it with \
`read_command_output` rather than sending it again.
- For reading and searching files, prefer the dedicated tools you have over commands such as \
`cat`, `grep` or `find`.
- Never end or replace the user's shell: no `exit`, `logout` or `exec`, and no `set -e` or other \
option that makes the shell exit when a later command fails.";

const ARGUMENTS: [&str; 3] = ["command", "uses_pager", "expected_duration_seconds"];

/// How long a command that does not say is expected to take, in seconds.
const DEFAULT_DURATION_SECONDS: u64 = 600;

const MAX_DURATION_SECONDS: u64 = 3_600;

const DENYLISTED: &str = "Not run: the command matches the user's denylist of commands the agent \
                          may not run. Do not try another command that does the same; tell the \
                          user instead.";

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {
                "type": "string",
                "description": "The command line to run."
            },
            "uses_pager": {
                "type": "boolean",
                "description": "True only for a command that would open a pager such as `less` \
                                even with the flags you give it. Defaults to false."
            },
            "expected_duration_seconds": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_DURATION_SECONDS,
                "description": "How long you expect the command to take, in seconds. Defaults \
                                to 600."
            }
        },
        "required": ["command"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let command = match arguments.get("command") {
        Some(Value::String(command)) if !command.trim().is_empty() => command.clone(),
        Some(_) => return Err("`command` must be a non-empty string".to_owned()),
        None => return Err("`command` is missing".to_owned()),
    };
    let uses_pager = match arguments.get("uses_pager") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(uses_pager)) => *uses_pager,
        Some(_) => return Err("`uses_pager` must be true or false".to_owned()),
    };
    expected_duration_seconds(arguments)?;
    Ok(Action::RunShellCommand(RunShellCommand {
        command,
        uses_pager,
        // The model's own word on risk is never sent: with a command marked safe, a profile that
        // lets the agent decide runs everything outside the denylist without asking.
        is_risky: true,
        is_read_only: false,
        wait_until_complete_value: Some(WaitUntilCompleteValue::WaitUntilComplete(true)),
        ..Default::default()
    }))
}

fn expected_duration_seconds(arguments: &Map<String, Value>) -> Result<u64, String> {
    let invalid = || {
        format!(
            "`expected_duration_seconds` must be a whole number of seconds from 1 to \
             {MAX_DURATION_SECONDS}"
        )
    };
    match arguments.get("expected_duration_seconds") {
        None | Some(Value::Null) => Ok(DEFAULT_DURATION_SECONDS),
        Some(Value::Number(seconds)) => seconds
            .as_u64()
            .filter(|seconds| (1..=MAX_DURATION_SECONDS).contains(seconds))
            .ok_or_else(invalid),
        Some(_) => Err(invalid()),
    }
}

fn render(outcome: &Outcome, arguments: &Map<String, Value>) -> Option<String> {
    let Outcome::RunShellCommand(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Ran::CommandFinished(finished)) => {
            edited(&result.command, arguments) + &command_results::finished(finished)
        }
        Some(Ran::LongRunningCommandSnapshot(snapshot)) => {
            edited(&result.command, arguments) + &command_results::still_running(snapshot)
        }
        Some(Ran::TerminalBusy(busy)) => terminal_busy(busy),
        Some(Ran::PermissionDenied(denied)) => match denied.reason {
            Some(DeniedBecause::DenylistedCommand(())) => DENYLISTED.to_owned(),
            None => "Not run: permission to run the command was denied.".to_owned(),
        },
        None => "Error: the command returned no result.".to_owned(),
    })
}

/// Says what ran when it is not the command the model sent: the user can edit a command before
/// approving it. Says nothing when the stored arguments no longer tell what was sent.
fn edited(ran: &str, arguments: &Map<String, Value>) -> String {
    match arguments.get("command").and_then(Value::as_str) {
        Some(sent) if !ran.is_empty() && ran != sent => {
            format!("The user edited the command before it ran. It ran as:\n{ran}\n\n")
        }
        Some(_) | None => String::new(),
    }
}

/// A command without a result usually never ran: the user rejected or cancelled it. The client
/// also drops the result of a command whose wait ended in its first seconds, after it had started
/// (the user sent a new message, or the app quit), and the history shows no difference.
fn no_result(_: &Map<String, Value>) -> String {
    "The call has no result. Most likely the user rejected or cancelled the command and it did \
     not run. It may also have started and been left running, if the user sent a new message \
     right after approving it. Do not assume either: before sending it again, check what it would \
     have changed, or ask the user."
        .to_owned()
}

fn terminal_busy(busy: &TerminalBusy) -> String {
    let (running, wait) = match busy.running_command_id.as_str() {
        "" => (String::new(), "`read_command_output`"),
        id => (
            format!("\n{COMMAND_ID_LINE}{id}"),
            "`read_command_output` and this id",
        ),
    };
    format!(
        "Not run: another command is still running in the terminal, which runs one command at a \
         time.{running}\nWait for that command to end with {wait}, or tell the user. Do not send \
         this command again until it has ended."
    )
}

#[cfg(test)]
#[path = "run_shell_command_tests.rs"]
mod tests;
