//! Replacing old history with a summary. A compaction call sends the main model its input on the
//! first messages of the root task with one more user message, the compaction prompt; what it
//! writes back streams into a summary message in the root task, which the client shows as the
//! conversation summarized, and the summary names the last message it covers. The latest finished
//! summary is the compaction point: later model inputs start from it, followed by the messages it
//! does not cover (see [`SincePoint`]). The client keeps the whole history, and a summary that was
//! never finished, as a Stop leaves one, is no point.

use api::client_action::{
    Action, AppendToMessageContent, BeginTransaction, CommitTransaction, RollbackTransaction,
    UpdateTaskMessage,
};
use api::message::Message as Kind;
use api::message::summarization::{ConversationSummary, SummaryType};
use instant::Instant;
use prost_types::FieldMask;
use warp_multi_agent_api as api;

use crate::command_session::{Payload, PayloadOutcome};
use crate::events::{self, Stamp};
use crate::server_data::{CliMode, ServerData};
use crate::transcript;

const SUMMARY_TEXT_PATH: &str = "summarization.conversation_summary.summary";
const FINISHED_PATHS: [&str; 3] = [
    "summarization.finished_duration",
    "summarization.conversation_summary.token_count",
    "server_message_data",
];

/// What a compaction is for.
pub(crate) enum Compaction {
    /// `/compact`, with what the user asked for in particular: the request ends with the summary.
    Requested(String),
    /// Before a model call whose input is too large, or after one the endpoint refused as such.
    Auto,
}

/// The position in `history` of the compaction point: the latest finished conversation summary.
pub(crate) fn point(history: &[api::Message]) -> Option<usize> {
    history
        .iter()
        .rposition(|message| summary(message).is_some())
}

/// Where the messages that the summary at `at` in `history` covers end: after the last message its
/// compaction call held, or at the summary when it does not name that message.
fn covered_end(history: &[api::Message], at: usize) -> usize {
    ServerData::read(&history[at].server_message_data)
        .covers_through
        .and_then(|id| history[..at].iter().rposition(|message| message.id == id))
        .map_or(at, |last| last + 1)
}

/// What the main model's input holds of a root task's history: the compaction point, if there is
/// one, and the messages since. Those divide into what the model has answered, which a summary can
/// stand in for, and the prompts that wait for an answer, which it cannot. Which request wrote a
/// message does not matter: a Retry answers the prompt of an earlier one.
///
/// The ranges a summary can cover are empty when they hold nothing the model sees.
pub(crate) struct SincePoint<'a> {
    /// The summary at the compaction point, and the messages it covers.
    pub(crate) point: Option<(&'a str, &'a [api::Message])>,
    /// The messages the point does not cover, in history order, without any summary.
    pub(crate) messages: Vec<&'a api::Message>,
    /// How many of `messages` come before the first prompt that waits for an answer.
    answered: usize,
}

impl<'a> SincePoint<'a> {
    pub(crate) fn of(history: &'a [api::Message]) -> Self {
        let point = point(history).and_then(|at| {
            let covered = &history[..covered_end(history, at)];
            Some((summary(&history[at])?, covered))
        });
        let covered = point.map_or(0, |(_, covered)| covered.len());
        let messages: Vec<_> = history[covered..]
            .iter()
            .filter(|message| !matches!(message.message, Some(Kind::Summarization(_))))
            .collect();
        let spoken = messages
            .iter()
            .rposition(|message| is_output(message))
            .map_or(0, |last| last + 1);
        let answered = messages[spoken..]
            .iter()
            .position(|message| waits_for_answer(message, &messages))
            .map_or(messages.len(), |first| spoken + first);
        Self {
            point,
            messages,
            answered,
        }
    }

    /// The messages before the prompts that wait for an answer.
    pub(crate) fn answered(&self) -> &[&'a api::Message] {
        visible(&self.messages[..self.answered])
    }

    /// What a summary covers to make the input shorter: the [`answered`](Self::answered) messages,
    /// or, when there are none, those before the prompts of the latest request that brought any.
    pub(crate) fn coverable(&self) -> &[&'a api::Message] {
        let answered = self.answered();
        if !answered.is_empty() {
            return answered;
        }
        let latest = self.messages.iter().rfind(|message| is_prompt(message));
        let start = self.messages.iter().position(|message| {
            is_prompt(message) && latest.is_some_and(|last| last.request_id == message.request_id)
        });
        visible(&self.messages[..start.unwrap_or(0)])
    }

    /// What a summary covers when the call on the [`coverable`](Self::coverable) messages is itself
    /// too long: those that the input of the latest answered main-model call among them held, which
    /// are the ones before the first message that call's round stored.
    pub(crate) fn narrower(&self) -> &[&'a api::Message] {
        let coverable = self.coverable();
        let recorded_at = coverable.iter().rposition(|message| {
            ServerData::read(&message.server_message_data)
                .usage
                .is_some()
        });
        let Some(recorded_at) = recorded_at else {
            return &[];
        };
        // The record sits on the round's last text or reasoning message, or on its first call when
        // it stored neither, so the round's messages before it are its text and reasoning.
        let start = coverable[..recorded_at]
            .iter()
            .rposition(|message| {
                message.request_id != coverable[recorded_at].request_id
                    || !matches!(
                        message.message,
                        Some(Kind::AgentOutput(_) | Kind::AgentReasoning(_))
                    )
            })
            .map_or(0, |before| before + 1);
        visible(&coverable[..start])
    }
}

/// `messages`, or none of them when they hold nothing the model sees.
fn visible<'m, 'a>(messages: &'m [&'a api::Message]) -> &'m [&'a api::Message] {
    if messages
        .iter()
        .any(|message| is_prompt(message) || is_output(message))
    {
        messages
    } else {
        &[]
    }
}

/// Whether the main model reads `message` as a prompt of the user: a query, or the Subagent call of
/// a question about a command.
pub(crate) fn is_prompt(message: &api::Message) -> bool {
    match &message.message {
        Some(Kind::UserQuery(_)) => true,
        Some(Kind::ToolCall(_)) => ServerData::read(&message.server_message_data)
            .cli
            .is_some_and(|cli| cli.mode == CliMode::Query),
        _ => false,
    }
}

/// Whether `message` is a prompt that asks something of the main model. The record of a question
/// does not once the subtask closed unseen (see
/// [`asked_while_running`](crate::prompt::asked_while_running)); `messages` holds its result.
fn waits_for_answer(message: &api::Message, messages: &[&api::Message]) -> bool {
    if !is_prompt(message) {
        return false;
    }
    let Some(Kind::ToolCall(call)) = &message.message else {
        return true;
    };
    let closed = messages.iter().find_map(|message| match &message.message {
        Some(Kind::ToolCallResult(result)) if result.tool_call_id == call.tool_call_id => {
            transcript::closed_payload(message)
        }
        _ => None,
    });
    !matches!(
        closed,
        Some(Payload {
            outcome: PayloadOutcome::Unseen,
            ..
        })
    )
}

/// Whether `message` is output of the main model that its later inputs show: text or a call. They
/// show reasoning only with the calls it led to.
fn is_output(message: &api::Message) -> bool {
    match &message.message {
        Some(Kind::AgentOutput(output)) => !output.text.is_empty(),
        Some(Kind::ToolCall(_)) => ServerData::read(&message.server_message_data)
            .model_call
            .is_some(),
        _ => false,
    }
}

/// The text of `message` when it is a finished conversation summary.
fn summary(message: &api::Message) -> Option<&str> {
    let Some(Kind::Summarization(api::message::Summarization {
        finished_duration: Some(_),
        summary_type: Some(SummaryType::ConversationSummary(summary)),
    })) = &message.message
    else {
        return None;
    };
    Some(&summary.summary)
}

/// Writes a summary into a task as it streams. The summary goes out inside a transaction, so a
/// compaction that fails takes it back whole.
pub(crate) struct SummaryWriter {
    stamp: Stamp,
    /// The summary as the task holds it so far.
    message: api::Message,
    started_at: Instant,
}

impl SummaryWriter {
    /// Opens a transaction and adds an empty, unfinished summary, which the client shows as the
    /// conversation being summarized.
    pub(crate) fn open(stamp: Stamp) -> (Self, Vec<Action>) {
        let message = stamp.message(summary_kind(String::new(), None, 0));
        let actions = vec![
            Action::BeginTransaction(BeginTransaction {}),
            events::add_messages(&stamp.task_id, vec![message.clone()]),
        ];
        let started_at = stamp.clock.instant();
        let writer = Self {
            stamp,
            message,
            started_at,
        };
        (writer, actions)
    }

    pub(crate) fn text(&self) -> &str {
        match &self.message.message {
            Some(Kind::Summarization(api::message::Summarization {
                summary_type: Some(SummaryType::ConversationSummary(summary)),
                ..
            })) => &summary.summary,
            _ => "",
        }
    }

    pub(crate) fn append(&mut self, text: String) -> Action {
        if let Some(Kind::Summarization(api::message::Summarization {
            summary_type: Some(SummaryType::ConversationSummary(summary)),
            ..
        })) = &mut self.message.message
        {
            summary.summary.push_str(&text);
        }
        Action::AppendToMessageContent(AppendToMessageContent {
            task_id: self.stamp.task_id.clone(),
            message: Some(self.patch(summary_kind(text, None, 0))),
            mask: Some(mask(&[SUMMARY_TEXT_PATH])),
        })
    }

    /// The summary as the task will hold it once finished now, with `token_count` and no data of
    /// the harness's yet.
    pub(crate) fn finished(&self, token_count: i32) -> api::Message {
        let elapsed = self.stamp.clock.instant().duration_since(self.started_at);
        api::Message {
            message: Some(summary_kind(
                self.text().to_owned(),
                prost_types::Duration::try_from(elapsed).ok(),
                token_count,
            )),
            ..self.message.clone()
        }
    }

    /// Makes the summary in the task `stored`, a [`finished`](Self::finished) summary, and closes
    /// the transaction.
    pub(crate) fn finish(self, stored: &api::Message) -> Vec<Action> {
        let mut patch = self.patch(stored.message.clone().expect("a summary has a kind"));
        patch.server_message_data = stored.server_message_data.clone();
        vec![
            Action::UpdateTaskMessage(UpdateTaskMessage {
                task_id: self.stamp.task_id.clone(),
                message: Some(patch),
                mask: Some(mask(&FINISHED_PATHS)),
            }),
            Action::CommitTransaction(CommitTransaction {}),
        ]
    }

    /// Takes the summary out of the task and closes the transaction.
    pub(crate) fn withdraw(self) -> Vec<Action> {
        vec![
            Action::RollbackTransaction(RollbackTransaction {}),
            // The client redraws nothing on a rollback; adding no message redraws it.
            events::add_messages(&self.stamp.task_id, Vec::new()),
        ]
    }

    fn patch(&self, kind: Kind) -> api::Message {
        api::Message {
            id: self.message.id.clone(),
            task_id: self.stamp.task_id.clone(),
            request_id: self.stamp.request_id.clone(),
            message: Some(kind),
            ..Default::default()
        }
    }
}

fn summary_kind(
    text: String,
    finished_duration: Option<prost_types::Duration>,
    token_count: i32,
) -> Kind {
    Kind::Summarization(api::message::Summarization {
        finished_duration,
        summary_type: Some(SummaryType::ConversationSummary(ConversationSummary {
            summary: text,
            token_count,
        })),
    })
}

fn mask(paths: &[&str]) -> FieldMask {
    FieldMask {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
    }
}
