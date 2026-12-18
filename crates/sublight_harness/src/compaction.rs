//! The compaction point of a conversation: the latest finished conversation summary in the root
//! task. A summary that was never finished, as a Stop leaves one, is no point.

use api::message::Message as Kind;
use api::message::summarization::SummaryType;
use warp_multi_agent_api as api;

/// The position in `history` of the compaction point: the latest finished conversation summary.
pub(crate) fn point(history: &[api::Message]) -> Option<usize> {
    history
        .iter()
        .rposition(|message| summary(message).is_some())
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
