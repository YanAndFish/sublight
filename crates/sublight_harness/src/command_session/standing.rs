//! Where a command's subtask stands, read from its messages and from what a request adds to them,
//! as if that were stored already. A request that failed or was refused leaves its inputs in the
//! history and nothing else, so the next one goes on from there only if both read alike.

use std::collections::HashSet;
use std::time::SystemTime;

use api::message::Message as Kind;
use api::message::tool_call_result::Result as Outcome;
use warp_multi_agent_api as api;

use super::{CommandSession, Ending, call_message};
use crate::server_data::{self, CliMode, ServerData, Wait};
use crate::tools::cli::{self, CommandState};
use crate::turn::NewInput;
use crate::wait;

pub(super) struct Standing {
    /// How the command came out, once any result in the subtask says so. A result that comes after
    /// its call got a cancel counts too: the command ended all the same.
    pub(super) over: Option<Ending>,
    pub(super) turn: Turn,
    /// What the request brings of the command still running.
    pub(super) news: Option<News>,
}

/// Who acts on the next state of a command that still runs.
#[derive(Clone, Copy)]
pub(super) enum Turn {
    /// The harness, which waits for the command to end.
    Harness,
    /// The subagent, which has not been in yet, now that the wait is over.
    Due,
    /// The subagent, which is at work or has something of the user's to answer.
    Subagent,
    /// The harness, which reads the command on after the subagent stopped.
    Stopped,
    /// Nobody, since the subagent answered the user's question about the command. Only the
    /// command's end still matters.
    Answered,
}

/// Results of the subtask's calls in one request, by what the most telling one is worth.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum News {
    /// The result of a call that had one already. No model input shows it.
    Late,
    /// A read that came back long before its time, for no reason the client gives.
    Early,
    Fresh,
}

impl Standing {
    /// Where `session` stands at `now_ms` once `items` joined it.
    pub(super) fn of(session: &CommandSession, items: &[NewInput], now_ms: u64) -> Self {
        let mut standing = Self {
            over: None,
            turn: match session.cli.mode {
                CliMode::Wait => Turn::Harness,
                CliMode::Interact | CliMode::Query => Turn::Subagent,
            },
            news: None,
        };
        let mut answered = HashSet::new();
        for message in &session.history {
            match &message.message {
                Some(Kind::ToolCall(_)) => standing.call(message),
                Some(Kind::ToolCallResult(result)) => {
                    answered.insert(result.tool_call_id.as_str());
                    if let Some(call) = call_message(&session.history, &result.tool_call_id)
                        && let Some(outcome) = &result.result
                    {
                        standing.result(call, outcome, stored_ms(message).unwrap_or(now_ms));
                    }
                }
                Some(Kind::AgentOutput(_))
                    if ServerData::read(&message.server_message_data).answered =>
                {
                    standing.turn = Turn::Answered;
                }
                Some(Kind::UserQuery(_) | Kind::AgentOutput(_) | Kind::AgentReasoning(_)) => {
                    standing.turn = Turn::Subagent;
                }
                _ => {}
            }
        }
        for item in items {
            match item {
                NewInput::UserQuery(_) | NewInput::CommandQuestion(_) => {
                    if session.is_prompted_by(item) {
                        standing.turn = Turn::Subagent;
                    }
                }
                NewInput::ToolCallResult {
                    tool_call_id,
                    result,
                } => {
                    let Some(call) = call_message(&session.history, tool_call_id) else {
                        continue;
                    };
                    let news = standing.result(call, result, now_ms);
                    let is_first = answered.insert(tool_call_id.as_str());
                    let news = news.map(|news| if is_first { news } else { News::Late });
                    standing.news = standing.news.max(news);
                }
            }
        }
        standing
    }

    fn call(&mut self, call: &api::Message) {
        let data = ServerData::read(&call.server_message_data);
        self.turn = match (data.wait, self.turn) {
            (None, turn) if data.model_call.is_none() => turn,
            (None, _) => Turn::Subagent,
            (Some(wait), _) if wait.subagent_stopped => Turn::Stopped,
            // A look the harness asked for at once, which is for the subagent.
            (Some(wait), Turn::Harness) if wait.hop_seconds == 0 => Turn::Due,
            (Some(wait), Turn::Stopped) if wait.hop_seconds == 0 => Turn::Subagent,
            (Some(_), turn) => turn,
        };
    }

    /// Takes in `outcome`, the result of `call` that came at `at_ms`, and returns what it is worth
    /// when it says that the command still runs.
    fn result(&mut self, call: &api::Message, outcome: &Outcome, at_ms: u64) -> Option<News> {
        let checked = match seen(call, outcome)? {
            Seen::Running { checked } => checked,
            Seen::Over(ending) => {
                self.over = match (self.over.take(), ending) {
                    (Some(Ending::Ended(finished)), _) => Some(Ending::Ended(finished)),
                    (_, Ending::Ended(finished)) => Some(Ending::Ended(finished)),
                    (Some(earlier), _) => Some(earlier),
                    (None, ending) => Some(ending),
                };
                return None;
            }
        };
        // A result of the subagent's own call carries no wait.
        let Some(read) = ServerData::read(&call.server_message_data).wait else {
            self.turn = match self.turn {
                // Every call had its result or its cancel before the answer: this one is late.
                Turn::Answered => Turn::Answered,
                Turn::Harness | Turn::Due | Turn::Subagent | Turn::Stopped => Turn::Subagent,
            };
            return Some(News::Fresh);
        };
        let checked = checked && wait::came_back_before_its_time(&read, at_ms);
        let early = !checked && wait::came_back_early(&read, at_ms);
        self.turn = self.turn.after(&read, checked, early, at_ms);
        Some(if early { News::Early } else { News::Fresh })
    }
}

impl Turn {
    /// Whose turn it is once `read` came back at `at_ms` with the command still running: because
    /// the user `checked`, `early` for no reason the client gives, or in its time.
    fn after(self, read: &Wait, checked: bool, early: bool, at_ms: u64) -> Self {
        match self {
            Self::Harness if checked || early || wait::is_up(read.deadline_ms, at_ms) => Self::Due,
            Self::Stopped if checked => Self::Subagent,
            Self::Harness | Self::Due | Self::Subagent | Self::Stopped | Self::Answered => self,
        }
    }
}

/// What a result of one of the subtask's calls says of the command.
enum Seen {
    /// The command runs on, or the result of a call of the subagent says nothing of it. `checked`
    /// when the client says that it cut the call short, as it does when the user asks for a look.
    Running {
        checked: bool,
    },
    Over(Ending),
}

/// What `outcome`, the result of `call`, says; `None` for a call the client cancelled, and for a read
/// of the harness whose result is no read, which saw nothing: what comes with it decides.
fn seen(call: &api::Message, outcome: &Outcome) -> Option<Seen> {
    if let Outcome::Cancel(()) = outcome {
        return None;
    }
    Some(match cli::command_state(outcome) {
        Some(CommandState::Running(snapshot)) => Seen::Running {
            checked: snapshot.is_preempted,
        },
        Some(CommandState::Ended(finished)) => Seen::Over(Ending::Ended(finished.clone())),
        Some(CommandState::Gone(error)) => Seen::Over(Ending::Gone(error.copied())),
        None if ServerData::read(&call.server_message_data)
            .model_call
            .is_some() =>
        {
            Seen::Running { checked: false }
        }
        None => {
            log::debug!("A read of a command's subtask has a result that is no read");
            return None;
        }
    })
}

/// When the harness wrote `message`.
fn stored_ms(message: &api::Message) -> Option<u64> {
    let time = SystemTime::try_from(message.timestamp?).ok()?;
    Some(server_data::to_millis(time))
}
