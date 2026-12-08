//! Waiting for a long command without calling the model. A request that brings back a "still
//! running" snapshot of a command the model ran is answered with a read of that command instead of
//! a model call, and so is each read that comes back still running, until the command ends or the
//! time the model expected it to take is used up. The model then sees one call and one result.

use std::time::{Duration, SystemTime};

use api::message::Message as Kind;
use api::message::tool_call::Tool as Action;
use api::message::tool_call::read_shell_command_output::Delay;
use api::message::tool_call_result::Result as Outcome;
use api::read_shell_command_output_result::Result as Read;
use api::run_shell_command_result::Result as Ran;
use warp_multi_agent_api as api;

use crate::server_data::{self, ServerData, Wait};
use crate::tools;

/// The longest one read waits: the client waits no longer, whatever it is asked.
const MAX_HOP_SECONDS: u64 = 120;

/// A read to send in place of a model call.
pub(crate) struct Hop {
    pub(crate) command_id: String,
    pub(crate) delay: Delay,
    pub(crate) wait: Wait,
}

/// Where a wait stands when a snapshot arrives.
enum Stage {
    /// The model's command came back still running: a wait starts.
    Start {
        for_call: String,
        expected: Duration,
    },
    /// A read of a wait came back with the command still running.
    Continue(Wait),
}

/// The read that goes on waiting, given the history before this request and the messages the
/// request wrote back to it, or `None` when the model is to be called. A query among them always
/// calls the model. A snapshot that answers a read the model sent goes to the model too: the model's
/// reads wait once.
pub(crate) fn next_hop(
    before: &[api::Message],
    written: &[api::Message],
    now: SystemTime,
) -> Option<Hop> {
    if written
        .iter()
        .any(|message| matches!(message.message, Some(Kind::UserQuery(_))))
    {
        return None;
    }
    let (command_id, stage) = written
        .iter()
        .enumerate()
        .find_map(|(index, message)| still_running(before, &written[..index], message))?;
    let now_ms = server_data::to_millis(now);
    let (for_call, deadline_ms) = match stage {
        Stage::Start { for_call, expected } => {
            let expected_ms = u64::try_from(expected.as_millis()).unwrap_or(u64::MAX);
            (for_call, now_ms.saturating_add(expected_ms))
        }
        Stage::Continue(wait) => {
            // A client that came back early every time would have the harness send request after
            // request without a model call, unseen by the user. A wall clock set back stops the
            // wait as well.
            let waited_ms = now_ms.checked_sub(wait.sent_ms);
            let asked_ms = wait.hop_seconds.saturating_mul(1_000);
            if waited_ms.is_none_or(|waited_ms| waited_ms < asked_ms / 2) {
                log::debug!(
                    "Stopped waiting for a command: a read asked to wait {} s came back after \
                     {waited_ms:?} ms",
                    wait.hop_seconds
                );
                return None;
            }
            (wait.for_call, wait.deadline_ms)
        }
    };
    let left_seconds = deadline_ms.saturating_sub(now_ms) / 1_000;
    if left_seconds == 0 {
        log::debug!("Stopped waiting for a command: the time it was expected to take is up");
        return None;
    }
    let (delay, hop_seconds) = if left_seconds >= MAX_HOP_SECONDS {
        (Delay::OnCompletion(()), MAX_HOP_SECONDS)
    } else {
        let seconds = i64::try_from(left_seconds).expect("fewer than 120 seconds");
        (
            Delay::Duration(prost_types::Duration { seconds, nanos: 0 }),
            left_seconds,
        )
    };
    Some(Hop {
        command_id,
        delay,
        wait: Wait {
            for_call,
            deadline_ms,
            sent_ms: now_ms,
            hop_seconds,
        },
    })
}

/// The command id and the wait's stage when `message`, written back after `written_before`, is the
/// first result of a call it can wait for, and says the command is still running. A later result
/// of a call is never shown to the model, so it moves no wait.
fn still_running(
    before: &[api::Message],
    written_before: &[api::Message],
    message: &api::Message,
) -> Option<(String, Stage)> {
    let Some(Kind::ToolCallResult(result)) = &message.message else {
        return None;
    };
    let command_id = snapshot_command_id(result.result.as_ref()?)?;
    if command_id.is_empty()
        || before
            .iter()
            .chain(written_before)
            .any(|earlier| answers(earlier, &result.tool_call_id))
    {
        return None;
    }
    let (call, data) = before.iter().find_map(|earlier| {
        let Some(Kind::ToolCall(call)) = &earlier.message else {
            return None;
        };
        (call.tool_call_id == result.tool_call_id)
            .then(|| (call, ServerData::read(&earlier.server_message_data)))
    })?;
    let stage = if let Some(wait) = data.wait {
        Stage::Continue(wait)
    } else if let (Some(model_call), Some(Action::RunShellCommand(_))) =
        (data.model_call, &call.tool)
    {
        Stage::Start {
            for_call: call.tool_call_id.clone(),
            expected: tools::expected_duration(&model_call.arguments),
        }
    } else {
        return None;
    };
    Some((command_id.to_owned(), stage))
}

fn snapshot_command_id(outcome: &Outcome) -> Option<&str> {
    if let Outcome::RunShellCommand(ran) = outcome {
        return match &ran.result {
            Some(Ran::LongRunningCommandSnapshot(snapshot)) => Some(&snapshot.command_id),
            Some(Ran::CommandFinished(_) | Ran::PermissionDenied(_) | Ran::TerminalBusy(_))
            | None => None,
        };
    }
    if let Outcome::ReadShellCommandOutput(read) = outcome {
        return match &read.result {
            Some(Read::LongRunningCommandSnapshot(snapshot)) => Some(&snapshot.command_id),
            Some(Read::CommandFinished(_) | Read::Error(_)) | None => None,
        };
    }
    None
}

fn answers(message: &api::Message, tool_call_id: &str) -> bool {
    matches!(&message.message, Some(Kind::ToolCallResult(result)) if result.tool_call_id == tool_call_id)
}
