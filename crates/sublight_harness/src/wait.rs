//! Waiting for a long command without calling the model: how long each read the harness sends in
//! its place waits, and when the wait stops. A wait ends at a deadline, unless it goes on until the
//! command ends; its last read before the deadline is cut to the time left, and a read that comes
//! back still running long before its time stops the wait.

use api::message::tool_call::read_shell_command_output::Delay;
use warp_multi_agent_api as api;

use crate::server_data::Wait;

/// The longest one read waits: the client waits no longer, whatever it is asked.
const MAX_HOP_SECONDS: u64 = 120;

/// A read of a wait, before it is addressed to a command.
pub(crate) struct Hop {
    pub(crate) delay: Delay,
    pub(crate) deadline_ms: u64,
    pub(crate) sent_ms: u64,
    pub(crate) hop_seconds: u64,
    pub(crate) subagent_stopped: bool,
}

impl Hop {
    /// The record of this read, for a wait that `for_call` stands for.
    pub(crate) fn marker(&self, for_call: String) -> Wait {
        Wait {
            for_call,
            deadline_ms: self.deadline_ms,
            sent_ms: self.sent_ms,
            hop_seconds: self.hop_seconds,
            subagent_stopped: self.subagent_stopped,
        }
    }
}

/// The next read of a wait that ends at `deadline_ms`, sent at `now_ms`, or `None` when less than a
/// second of the wait is left. A read waits until the command ends while two minutes or more are
/// left, and the time left otherwise, so the wait stops at its deadline.
pub(crate) fn next(deadline_ms: u64, now_ms: u64) -> Option<Hop> {
    if is_up(deadline_ms, now_ms) {
        log::debug!("Stopped waiting for a command: the time it was expected to take is up");
        return None;
    }
    let left_seconds = seconds_left(deadline_ms, now_ms);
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
        delay,
        deadline_ms,
        sent_ms: now_ms,
        hop_seconds,
        subagent_stopped: false,
    })
}

/// Whether less than a second is left at `now_ms` of a wait that ends at `deadline_ms`.
pub(crate) fn is_up(deadline_ms: u64, now_ms: u64) -> bool {
    seconds_left(deadline_ms, now_ms) == 0
}

fn seconds_left(deadline_ms: u64, now_ms: u64) -> u64 {
    deadline_ms.saturating_sub(now_ms) / 1_000
}

/// A read past the deadline `deadline_ms`, sent at `now_ms`, for a wait that goes on until the
/// command ends: it waits as long as one read can.
pub(crate) fn past_deadline(deadline_ms: u64, now_ms: u64) -> Hop {
    Hop {
        delay: Delay::OnCompletion(()),
        deadline_ms,
        sent_ms: now_ms,
        hop_seconds: MAX_HOP_SECONDS,
        subagent_stopped: false,
    }
}

/// A read sent at `now_ms`, once the subagent stopped, for a wait that ends at `deadline_ms`: it
/// waits as long as one read can, whatever the deadline.
pub(crate) fn after_subagent_stopped(deadline_ms: u64, now_ms: u64) -> Hop {
    Hop {
        subagent_stopped: true,
        ..past_deadline(deadline_ms, now_ms)
    }
}

/// A read that returns at once, sent at `now_ms` for a wait that ends at `deadline_ms`.
pub(crate) fn at_once(deadline_ms: u64, now_ms: u64) -> Hop {
    Hop {
        delay: Delay::Duration(prost_types::Duration {
            seconds: 0,
            nanos: 0,
        }),
        deadline_ms,
        sent_ms: now_ms,
        hop_seconds: 0,
        subagent_stopped: false,
    }
}

/// Whether `read`, back at `at_ms` with the command still running and marked by the client as cut
/// short, came back because the user asked for a look. The client marks one other result so: that of
/// a read until the command ends which waited as long as it could.
pub(crate) fn came_back_before_its_time(read: &Wait, at_ms: u64) -> bool {
    read.hop_seconds < MAX_HOP_SECONDS
        || waited_ms(read, at_ms).is_none_or(|waited_ms| waited_ms < asked_ms(read))
}

/// Whether `read`, back at `at_ms` with the command still running, waited less than half of what it
/// asked for. A client that came back early every time would have the harness send request after
/// request without a model call, unseen by the user. A wall clock set back counts as early too.
pub(crate) fn came_back_early(read: &Wait, at_ms: u64) -> bool {
    waited_ms(read, at_ms).is_none_or(|waited_ms| waited_ms < asked_ms(read) / 2)
}

/// How long `read` had waited at `at_ms`, or `None` when the wall clock was set back meanwhile.
fn waited_ms(read: &Wait, at_ms: u64) -> Option<u64> {
    at_ms.checked_sub(read.sent_ms)
}

fn asked_ms(read: &Wait) -> u64 {
    read.hop_seconds.saturating_mul(1_000)
}
