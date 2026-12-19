//! The texts of the two result shapes that `run_shell_command` and `read_command_output` share: a
//! command that has finished, and a snapshot of one that was still running.

use api::{LongRunningShellCommandSnapshot, ShellCommandFinished};
use warp_multi_agent_api as api;

/// Starts the line of a result that names a running command by its id, which runs to the end of
/// the line. The model and the mock endpoint read the id from it.
pub(super) const COMMAND_ID_LINE: &str = "Command id: ";

/// What the client marks the cursor with in a snapshot, should the snapshot not say.
pub(super) const CURSOR_MARKER: &str = "<|cursor|>";

/// The most bytes of output one result shows: about as much as a long compiler error, while a run
/// of noisy commands still leaves room in the context.
pub(super) const MAX_OUTPUT_BYTES: usize = 30_000;

/// How much of [`MAX_OUTPUT_BYTES`] goes to the start of a longer output. The rest goes to its end,
/// where a failing command usually says why.
pub(super) const HEAD_BYTES: usize = 10_000;

/// The exit code of a command stopped by an interrupt, which is what Stop and Ctrl-C send.
const INTERRUPTED: i32 = 130;

pub(super) fn finished(finished: &ShellCommandFinished) -> String {
    let mut text = format!("Exit code: {}", finished.exit_code);
    if finished.exit_code == INTERRUPTED {
        text.push_str(
            "\nThe user most likely interrupted this command. Do not run it again on your own: ask \
             the user whether it is still needed.",
        );
    }
    let output = finished.output.trim_end();
    if output.is_empty() {
        text.push_str("\nThe command printed nothing.");
    } else {
        text.push_str("\nOutput:\n");
        text.push_str(&capped(output));
    }
    text
}

pub(super) fn still_running(snapshot: &LongRunningShellCommandSnapshot) -> String {
    let marker = match snapshot.cursor.as_str() {
        "" => CURSOR_MARKER,
        cursor => cursor,
    };
    let screen = snapshot.output.replace(marker, "");
    let screen = screen.trim_end();
    let mut text = format!(
        "The command was still running when this result was taken.\n{COMMAND_ID_LINE}{}\n",
        snapshot.command_id
    );
    match (snapshot.is_alt_screen_active, screen.is_empty()) {
        (_, true) => text.push_str("It had printed nothing yet."),
        (true, false) => {
            text.push_str("It shows a full-screen program. Its current screen:\n");
            text.push_str(&capped(screen));
        }
        (false, false) => {
            text.push_str("Output so far:\n");
            text.push_str(&capped(screen));
        }
    }
    text.push_str(
        "\n\nYou have no tool that writes input to a running command. To keep waiting for it, call \
         `read_command_output` with this command id. Until it ends the terminal is busy: do not \
         send it again, and do not start another command. If it is waiting for input, tell the \
         user: once this turn has ended, they can type into it themselves.",
    );
    text
}

/// `output` whole when it fits in [`MAX_OUTPUT_BYTES`]; otherwise its start and its end, with a
/// note on what was left out in between. Each end is cut at a line break when that keeps at least
/// half of its share, and inside a line otherwise.
pub(super) fn capped(output: &str) -> String {
    if output.len() <= MAX_OUTPUT_BYTES {
        return output.to_owned();
    }
    let head_limit = output.floor_char_boundary(HEAD_BYTES);
    let head_end = match output[..head_limit].rfind('\n') {
        Some(newline) if newline + 1 >= head_limit / 2 => newline + 1,
        Some(_) | None => head_limit,
    };
    let tail_share = MAX_OUTPUT_BYTES - head_end;
    let tail_limit = output.ceil_char_boundary(output.len() - tail_share);
    let tail_start = match output[tail_limit..].find('\n') {
        _ if output[..tail_limit].ends_with('\n') => tail_limit,
        Some(newline) if output.len() - (tail_limit + newline + 1) >= tail_share / 2 => {
            tail_limit + newline + 1
        }
        Some(_) | None => tail_limit,
    };
    let head = &output[..head_end];
    let left_out = &output[head_end..tail_start];
    let bytes = counted(left_out.len(), "byte");
    let on_line_breaks = head.ends_with('\n') && output[..tail_start].ends_with('\n');
    let note = if on_line_breaks {
        let lines = counted(left_out.matches('\n').count(), "line");
        format!("[{lines} ({bytes}) left out here]")
    } else {
        format!("[{bytes} left out here]")
    };
    format!(
        "{}\n{note}\n{}",
        head.strip_suffix('\n').unwrap_or(head),
        &output[tail_start..]
    )
}

/// `count` with `noun`, made plural unless it is 1.
fn counted(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        _ => format!("{count} {noun}s"),
    }
}

#[cfg(test)]
#[path = "command_results_tests.rs"]
mod tests;
