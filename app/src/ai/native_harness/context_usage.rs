//! What a conversation's history says of its context window when no response reported it.

use persistence::model::ConversationUsageMetadata;
use warp_multi_agent_api as api;
use warp_multi_agent_api::message::Message as Kind;
use warp_multi_agent_api::message::summarization::SummaryType;

/// Makes the context window figures of `usage` those of `history`, the root task's messages after a
/// change that no response reported. How much of the window they take is unknown.
pub(crate) fn follow_history(usage: &mut ConversationUsageMetadata, history: &[api::Message]) {
    usage.context_window_usage = 0.0;
    usage.context_window_segments.clear();
    usage.was_summarized = history.iter().any(is_finished_summary);
}

fn is_finished_summary(message: &api::Message) -> bool {
    matches!(
        &message.message,
        Some(Kind::Summarization(api::message::Summarization {
            finished_duration: Some(_),
            summary_type: Some(SummaryType::ConversationSummary(_)),
        }))
    )
}
