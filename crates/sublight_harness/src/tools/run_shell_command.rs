//! `run_shell_command`: runs a command in the user's terminal session through the client's
//! `RunShellCommand` action.

use std::time::Duration;

use api::message::tool_call::run_shell_command::WaitUntilCompleteValue;
use api::message::tool_call::{RunShellCommand, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::permission_denied::Reason as DeniedBecause;
use api::read_shell_command_output_result::Result as Read;
use api::run_shell_command_result::{Result as Ran, TerminalBusy};
use api::shell_command_error::Type as ReadError;
use api::{LongRunningShellCommandSnapshot, ShellCommandError};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::command_results::{self, COMMAND_ID_LINE};
use super::{Tool, only_arguments};
use crate::command_session::Ending;
use crate::server_data::ModelCall;

pub(super) const TOOL: Tool = Tool {
    name: "run_shell_command",
    declared_as: api::ToolType::RunShellCommand,
    one_per_batch: false,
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
- Do not `cd` somewhere just to run one command there: give absolute paths, or the command's own \
option for the directory (`git -C`, `make -C`), so that a single command does not move the \
session. A `cd` is fine when you settle into the directory you will work in.
- The user may be asked to approve the command before it runs, and may edit it first. When the \
result says the user edited the command, the edited command is what they want: go on from it and \
do not send your original again.
- The terminal runs one command at a time. Send one `run_shell_command` call per response, with \
commands that belong together in one command line. A second call in the same response does not \
run when the first is still running after two seconds.
- Prefer commands that need no input while they run: pass the flags that make a command \
non-interactive, such as `--yes`. When a command has to be answered or driven while it runs, such \
as a prompt you can answer, a REPL, a debugger, an editor or any program with a text interface, \
set `interactive` to true and say in `task` what is to be done inside it. The command then runs \
with an agent at its side that reads its output and types into it for that task, and the call \
returns when the command has ended. A password or any other secret is entered by the user: the \
command is handed to them at that point.
- Avoid pagers: pass the flag that turns them off, such as `git --no-pager log`, or pipe the output \
to `cat`. Set `uses_pager` only for a command that would open a pager all the same. Its output is \
then piped through `cat`, and the exit code you get back is that of the pipe, not of the command.
- Give `expected_duration_seconds` for a command you expect to take longer than a few seconds, such \
as a build or a test run.
- The call returns when the command ends. A command still running after \
`expected_duration_seconds` is looked at more closely: while it makes progress the wait goes on, \
and when it is stuck it is cancelled. The result then lists the input that was sent to the command.
- A command that keeps running, such as a server or a watcher, holds the terminal, and this call \
does not return while it runs. When you need such a program running while you go on working, start \
it in the background with its output sent to a file, such as `npm run dev > dev.log 2>&1 &`, and \
read the file.
- For reading and searching files, prefer the dedicated tools you have over commands such as \
`cat`, `grep` or `find`. For changing files, prefer `edit_files` and `create_file` when you have \
them, since the user reviews those changes. Edit with a command only where a command is the better \
tool, such as one replacement across many files.
- Do not run a command only to tell the user something, such as `echo`. Write it in your reply.
- Avoid piping the output through filters such as `| grep`, `| sort`, `| uniq` or `| tail`. A \
filter can hold the output back until the command ends and can hide a prompt the command is \
waiting at, so a long command looks stuck. Let the output through: long output is shortened for \
you.
- The session is interactive and the user goes on using it, so a command must not end it or \
change its options: no `exit`, `logout`, `exec` or killing the shell, and no `set -e`, `set -u` or \
other option that makes the shell exit when a later command fails. Put such a command in a \
subshell instead, such as `( set -e; … )`. A command that breaks this rule is not run.";

const ARGUMENTS: [&str; 5] = [
    "command",
    "uses_pager",
    "expected_duration_seconds",
    "interactive",
    "task",
];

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
                                even with the flags you give it. Defaults to false. Ignored with \
                                `interactive`."
            },
            "expected_duration_seconds": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_DURATION_SECONDS,
                "description": "How long you expect the command to take, in seconds. Defaults \
                                to 600."
            },
            "interactive": {
                "type": "boolean",
                "description": "Set to true for a command that must be answered or driven while \
                                it runs. Needs `task`."
            },
            "task": {
                "type": "string",
                "description": "With `interactive`: what is to be done inside the running command \
                                and when that counts as done. The command is ended once the task \
                                is done, unless you say that it is to stay open for the user; the \
                                call then does not return until the user ends it."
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
    // A command piped through `cat` has no terminal to drive.
    let interactive = interaction(arguments)?.is_some();
    Ok(Action::RunShellCommand(RunShellCommand {
        command,
        uses_pager: uses_pager && !interactive,
        // The model's own word on risk is never sent: with a command marked safe, a profile that
        // lets the agent decide runs everything outside the denylist without asking.
        is_risky: true,
        is_read_only: false,
        wait_until_complete_value: Some(WaitUntilCompleteValue::WaitUntilComplete(true)),
        ..Default::default()
    }))
}

/// How long a call with these stored arguments expects its command to take; arguments that do not
/// say expect the default.
pub(crate) fn expected_duration(arguments: &str) -> Duration {
    Duration::from_secs(expected_seconds(arguments).unwrap_or(DEFAULT_DURATION_SECONDS))
}

/// How long the model said, in a call with these stored arguments, that its command would take.
pub(crate) fn expected_seconds(arguments: &str) -> Option<u64> {
    let Ok(Value::Object(arguments)) = serde_json::from_str(arguments) else {
        return None;
    };
    match arguments.get("expected_duration_seconds") {
        None | Some(Value::Null) => None,
        Some(_) => expected_duration_seconds(&arguments).ok(),
    }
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

/// What a call with these stored arguments asked to get done inside its command, when it ran the
/// command interactively.
pub(crate) fn interactive_task(arguments: &str) -> Option<String> {
    let Ok(Value::Object(arguments)) = serde_json::from_str(arguments) else {
        return None;
    };
    interaction(&arguments).ok().flatten()
}

/// The task to get done inside the command when `interactive` is true, `None` when it is not: a
/// `task` without it counts for nothing.
fn interaction(arguments: &Map<String, Value>) -> Result<Option<String>, String> {
    match arguments.get("interactive") {
        None | Some(Value::Null | Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => {}
        Some(_) => return Err("`interactive` must be true or false".to_owned()),
    }
    match arguments.get("task") {
        Some(Value::String(task)) if !task.trim().is_empty() => Ok(Some(task.clone())),
        Some(_) => Err("`task` must be a non-empty string".to_owned()),
        None => Err(
            "`task` is missing: with `interactive` true, say in `task` what is to be done inside \
             the command"
                .to_owned(),
        ),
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
            format!(
                "The user edited the command before it ran. The edited command is what they want: \
                 do not send your original again. It ran as:\n{ran}\n\n"
            )
        }
        Some(_) | None => String::new(),
    }
}

/// The text of a call that came back still running and that the harness then waited on: the
/// outcome of the wait's last read, after what the call's own first result says about what ran.
/// `waited` is how long the wait went on, when the stored times tell.
pub(crate) fn waited_text(
    call: &ModelCall,
    first: Option<&Outcome>,
    last_read: Option<&Outcome>,
    waited: Option<Duration>,
) -> String {
    let arguments = serde_json::from_str(&call.arguments).unwrap_or_default();
    let (edited, command_id) = match first {
        Some(Outcome::RunShellCommand(result)) => (
            edited(&result.command, &arguments),
            match &result.result {
                Some(Ran::LongRunningCommandSnapshot(snapshot)) => {
                    Some(snapshot.command_id.as_str())
                }
                Some(Ran::CommandFinished(_) | Ran::PermissionDenied(_) | Ran::TerminalBusy(_))
                | None => None,
            },
        ),
        Some(_) | None => (String::new(), None),
    };
    let id = command_id.map_or_else(String::new, |id| format!(" `{id}`"));
    // The read cannot tell what became of the command: after a follow-up it runs on, after a
    // restart it is gone, and the history looks the same.
    let may_have_ended = || {
        let check = match command_id {
            Some(command_id) => format!("`command_id` `{command_id}` and `wait_seconds` 0"),
            None => "`wait_seconds` 0".to_owned(),
        };
        format!(
            "The command{id} may still be running, or it may have ended. Check with \
             `read_command_output` with {check} before you assume either."
        )
    };
    let read = match last_read {
        None | Some(Outcome::Cancel(())) => {
            return format!(
                "{edited}The command started, and this call waited for it to end, but the wait was \
                 cancelled before it returned a result, for example because the user sent a new \
                 message or the app restarted. {}",
                may_have_ended()
            );
        }
        Some(Outcome::DeniedByHook(denied)) => {
            return format!(
                "{edited}The command started, and this call waited for it to end, but a hook denied \
                 the wait. The reason it gave: {}\n{}",
                denied.reason,
                may_have_ended()
            );
        }
        Some(Outcome::ReadShellCommandOutput(read)) => read,
        Some(_) => {
            log::debug!("A read of a wait has a result of another tool");
            return "The call returned a result that cannot be shown.".to_owned();
        }
    };
    match &read.result {
        Some(Read::CommandFinished(finished)) => edited + &command_results::finished(finished),
        Some(Read::LongRunningCommandSnapshot(snapshot)) => {
            edited + &still_running_after(snapshot, waited)
        }
        Some(Read::Error(error)) => edited + &read_failed(Some(error), &id),
        None => edited + &read_failed(None, &id),
    }
}

/// The text of a call whose command ran under a subtask, as the subtask closed on `ending`: what the
/// subtask saw of the command `command_id`, after what the call's own first result says about what
/// ran. `arguments` are the call's stored ones.
pub(crate) fn closed_text(
    arguments: &str,
    first: Option<&Outcome>,
    command_id: &str,
    ending: &Ending,
) -> String {
    let edited = match first {
        Some(Outcome::RunShellCommand(result)) => edited(
            &result.command,
            &serde_json::from_str(arguments).unwrap_or_default(),
        ),
        Some(_) | None => String::new(),
    };
    edited + &seen_text(command_id, ending, "this call")
}

/// The text of the command `command_id`, which the user asked a helper about while it ran, as the
/// helper's subtask closed on `ending`.
pub(crate) fn asked_text(command_id: &str, ending: &Ending) -> String {
    seen_text(command_id, ending, "the helper")
}

/// What `watcher` saw of the command `command_id` under a subtask that closed on `ending`.
fn seen_text(command_id: &str, ending: &Ending, watcher: &str) -> String {
    match ending {
        Ending::Ended(finished) => command_results::finished(finished),
        Ending::Gone(error) => read_failed(error.as_ref(), &format!(" `{command_id}`")),
        Ending::Unseen => format!(
            "The command started, but {watcher} stopped watching it before it was seen to end, \
             for example because the user took the command over or stopped it, or the app \
             restarted. The command `{command_id}` may have ended, or it may still be running. \
             Before you rely on either, check with `read_command_output` with `command_id` \
             `{command_id}` and `wait_seconds` 0. After a restart, that read reports that no \
             command has this id."
        ),
    }
}

/// The text of a snapshot the call returned once its wait stopped, `waited` after it began.
fn still_running_after(
    snapshot: &LongRunningShellCommandSnapshot,
    waited: Option<Duration>,
) -> String {
    let waited = waited.map_or_else(String::new, |waited| {
        format!(
            "This call waited {} for the command to end.\n",
            spoken(waited)
        )
    });
    waited + &command_results::still_running(snapshot)
}

/// The text of a command whose read could not tell how it ended: `error` is what the read returned,
/// `None` for no result, and `id` names the command after a space, or is empty.
fn read_failed(error: Option<&ShellCommandError>, id: &str) -> String {
    let unknown_end = "Whether and how it ended is unknown.";
    match error.map(|error| &error.r#type) {
        Some(Some(ReadError::CommandNotFound(()))) => format!(
            "Error: the command started, and then the terminal no longer had a command with the \
             id{id}. {unknown_end} Do not read this id again."
        ),
        Some(None) => format!(
            "Error: the command started, and then its output could not be read. {unknown_end}"
        ),
        None => format!(
            "Error: the command started, and then a read of it returned no result. {unknown_end}"
        ),
    }
}

/// `duration` in whole seconds up to two minutes, and in rounded minutes beyond.
fn spoken(duration: Duration) -> String {
    match duration.as_secs() {
        1 => "1 second".to_owned(),
        seconds @ 0..120 => format!("{seconds} seconds"),
        seconds => format!("about {} minutes", seconds.saturating_add(30) / 60),
    }
}

/// A command without a result usually never ran: the user rejected or cancelled it, or the client
/// cancelled it because an earlier command of the same batch was still running after its first two
/// seconds. The client also drops the result of a command whose wait ended in its first seconds,
/// after it had started (the user sent a new message, or the app quit), and the history shows no
/// difference between the three.
fn no_result(_: &Map<String, Value>) -> String {
    "The call has no result. Most likely the user rejected or cancelled the command and it did \
     not run. A command sent in the same response as an earlier one that was still running has \
     no result either: it did not run, and can be sent again once the earlier one has ended. It \
     may also have started and been left running, if the user sent a new message right after \
     approving it. Do not assume any of these: before sending it again, check what it would \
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
