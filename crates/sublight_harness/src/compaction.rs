//! Replacing old history with a summary. A compaction call sends the main model its input on the
//! first messages of the root task with one more user message, the compaction prompt; what it
//! writes back streams into a summary message in the root task, which the client shows as the
//! conversation summarized, and the summary names the last message it covers. The latest finished
//! summary is the compaction point: later model inputs start from it, followed by the messages it
//! does not cover (see [`transcript::chat_messages`](crate::transcript::chat_messages)). The client
//! keeps the whole history, and a summary that was never finished, as a Stop leaves one, is no
//! point.

use api::client_action::{
    Action, AppendToMessageContent, BeginTransaction, CommitTransaction, RollbackTransaction,
    UpdateTaskMessage,
};
use api::message::Message as Kind;
use api::message::summarization::{ConversationSummary, SummaryType};
use instant::Instant;
use prost_types::FieldMask;
use warp_multi_agent_api as api;

use crate::events::{self, Stamp};
use crate::server_data::ServerData;
use crate::usage;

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
pub(crate) fn covered_end(history: &[api::Message], at: usize) -> usize {
    ServerData::read(&history[at].server_message_data)
        .covers_through
        .and_then(|id| history[..at].iter().rposition(|message| message.id == id))
        .map_or(at, |last| last + 1)
}

/// How many of the first messages of `history` the input of the latest main-model call answered
/// since the compaction point held: those before the first message that call's round stored.
/// `None` when no call was answered since the point, or when those messages hold nothing a summary
/// would cover but the point.
pub(crate) fn last_answered_input(history: &[api::Message]) -> Option<usize> {
    let recorded_at = usage::latest_at(history)?;
    let recorded = &history[recorded_at];
    if summary(recorded).is_some() {
        return None;
    }
    // The record sits on the round's last text or reasoning message, or on its first call when it
    // stored neither, so the round's messages before it are its text and reasoning.
    let start = history[..recorded_at]
        .iter()
        .rposition(|message| {
            message.request_id != recorded.request_id
                || !matches!(
                    message.message,
                    Some(Kind::AgentOutput(_) | Kind::AgentReasoning(_))
                )
        })
        .map_or(0, |before| before + 1);
    let input = &history[..start];
    let uncovered = match point(input) {
        Some(at) => input.len() - covered_end(input, at) - 1,
        None => input.len(),
    };
    (uncovered > 0).then_some(start)
}

/// The text of `message` when it is a finished conversation summary.
pub(crate) fn summary(message: &api::Message) -> Option<&str> {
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
