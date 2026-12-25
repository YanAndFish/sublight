//! What the subagent reads about its command: its task, and the command's state as a snapshot
//! shows it, with the three timers.

use std::time::Duration;

use api::LongRunningShellCommandSnapshot;
use api::long_running_shell_command_activity::process_activity::State as ProcessState;
use warp_multi_agent_api as api;

use crate::server_data::{Cli, CliMode};
use crate::tools::command_results::{CURSOR_MARKER, capped};

/// What a hand-over returned once the user gave control back. Its snapshot is not shown here when a
/// read shows the command's state before the subagent goes on: the snapshot can arrive after that
/// read, and the text must not change once the subagent has read it.
pub(crate) const HANDED_BACK: &str = "The user has given control of the command back to you.";

/// What a hand-over returned when it was cut short: the user wrote instead of giving control back, or
/// declined to take it. The client does not say which.
pub(crate) const NO_WORD: &str = "The call ended without word from the user. They may still have \
                                  control of the command, may have given it back, or may have \
                                  declined to take it.";

/// The task of a subagent whose subtask waits for its command to end.
const WAIT_TASK: &str = "Wait for this command to end.";

/// The task of a subagent that answers the user's question about a command.
const QUERY_TASK: &str = "Answer the user's question below about this running command.";

/// How long the command has run, how long it was expected to take and how long its output has at
/// least stayed the same, each as far as the stored times tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Timers {
    pub(crate) running: Option<Duration>,
    pub(crate) expected: Option<Duration>,
    pub(crate) unchanged: Option<Duration>,
}

/// The subagent's task and its command, which open its model input.
pub(crate) fn task_text(cli: &Cli) -> String {
    let task = match (cli.task.as_str(), cli.mode) {
        ("", CliMode::Wait) => WAIT_TASK,
        (task, CliMode::Wait | CliMode::Interact) => task,
        (_, CliMode::Query) => QUERY_TASK,
    };
    let mut text = format!("Task: {task}\n\nCommand:\n{}", cli.command);
    if let Some(seconds) = cli.expected_seconds {
        text.push_str(&format!(
            "\n\nExpected to take: {}",
            clock(Duration::from_secs(seconds))
        ));
    }
    text
}

/// The command's state as `snapshot` shows it, `timers` after it started, with what the client
/// sampled of the command's processes when it sampled them. The cursor stays marked in the output.
pub(crate) fn state_text(snapshot: &LongRunningShellCommandSnapshot, timers: &Timers) -> String {
    let mut text = "The command is still running.".to_owned();
    let lines = [
        ("Running for", timers.running),
        ("Expected to take", timers.expected),
        ("Output unchanged for at least", timers.unchanged),
    ];
    for (label, duration) in lines {
        if let Some(duration) = duration {
            text.push_str(&format!("\n{label}: {}", clock(duration)));
        }
    }
    if let Some(activity) = &snapshot.activity {
        let since = activity
            .since_last_activity
            .and_then(|since| Duration::try_from(since).ok());
        if let Some(since) = since {
            text.push_str(&format!("\nProcesses last active: {} ago", clock(since)));
        }
        if let Some(process) = &activity.process {
            text.push_str(&format!(
                "\nProcess state: {}, with {}",
                process_state(process.state()),
                live_processes(process.live_process_count)
            ));
        }
    }
    let screen = match snapshot.cursor.as_str() {
        "" | CURSOR_MARKER => snapshot.output.clone(),
        cursor => snapshot.output.replace(cursor, CURSOR_MARKER),
    };
    let screen = screen.trim_end();
    let marked = if screen.contains(CURSOR_MARKER) {
        format!(", with `{CURSOR_MARKER}` where the cursor is")
    } else {
        String::new()
    };
    match (snapshot.is_alt_screen_active, screen.is_empty()) {
        (_, true) => text.push_str("\nIt has printed nothing yet."),
        (true, false) => {
            text.push_str(&format!(
                "\nIt shows a full-screen program. Its screen{marked}:\n"
            ));
            text.push_str(&capped(screen));
        }
        (false, false) => {
            text.push_str(&format!("\nOutput so far{marked}:\n"));
            text.push_str(&capped(screen));
        }
    }
    text
}

/// What `snapshot` shows, without the cursor and the blanks at its end: what tells whether the
/// output changed.
pub(crate) fn unmarked_output(snapshot: &LongRunningShellCommandSnapshot) -> String {
    let marker = match snapshot.cursor.as_str() {
        "" => CURSOR_MARKER,
        cursor => cursor,
    };
    snapshot.output.replace(marker, "").trim_end().to_owned()
}

/// The state the client found the command's processes in, reduced to the one that shows the most
/// progress.
fn process_state(state: ProcessState) -> &'static str {
    match state {
        ProcessState::Running => "running",
        ProcessState::Sleeping => "sleeping",
        ProcessState::DiskWait => "waiting on disk",
        ProcessState::Stopped => "stopped",
        ProcessState::Zombie => "exited, not yet reaped",
        ProcessState::Unspecified | ProcessState::Unknown => "unknown",
    }
}

fn live_processes(count: u32) -> String {
    match count {
        0 => "no live processes".to_owned(),
        1 => "1 live process".to_owned(),
        count => format!("{count} live processes"),
    }
}

/// `duration` in whole hours, minutes and seconds, leaving out the units that are zero.
fn clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let parts = [
        (seconds / 3_600, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let spoken: Vec<_> = parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count} {unit}"))
        .collect();
    if spoken.is_empty() {
        "0 s".to_owned()
    } else {
        spoken.join(" ")
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
