//! Sends the prompts queued on a conversation the harness answers when a command ends without the
//! harness hearing of it, which leaves the command's subtask open and the queue behind it.

use warp_core::features::FeatureFlag;
use warpui::{SingletonEntity as _, ViewContext};

use crate::ai::agent::conversation::AIConversationId;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::ai::blocklist::block::FinishReason;
use crate::ai::blocklist::queued_query::QueuedQueryModel;
use crate::terminal::TerminalView;

impl TerminalView {
    /// Sends the first prompt queued on `conversation_id`, whose command has just ended, if the
    /// harness left the command's subtask open. The harness closes the subtask in its answer, and
    /// the rest of the queue follows as after any turn.
    ///
    /// A conversation runs only while its agent view is open. `closes_inline_agent_view` says the
    /// command's end closes the inline one, and the prompt then opens the full-screen one, as a
    /// prompt typed at that point would. A user who left the agent view finds the queue as it was.
    pub(super) fn release_queue_behind_open_subtask(
        &mut self,
        conversation_id: AIConversationId,
        closes_inline_agent_view: bool,
        ctx: &mut ViewContext<Self>,
    ) {
        // The inline view closes after this event, and closing it stops the conversation, so a
        // prompt sent right now would be cancelled.
        ctx.spawn(async {}, move |me, _, ctx| {
            let has_prompt_to_send = QueuedQueryModel::as_ref(ctx)
                .peek_autofire(conversation_id)
                .is_some();
            if !has_prompt_to_send
                || !me
                    .ai_controller
                    .as_ref(ctx)
                    .harness_left_subtask_open(conversation_id, ctx)
            {
                return;
            }
            if FeatureFlag::AgentView.is_enabled()
                && !me.agent_view_controller.as_ref(ctx).is_active()
            {
                if !closes_inline_agent_view {
                    return;
                }
                me.enter_agent_view_for_conversation(
                    None,
                    AgentViewEntryOrigin::AutoFollowUp,
                    conversation_id,
                    ctx,
                );
            }
            me.drain_queued_prompts(conversation_id, FinishReason::Complete, ctx);
        });
    }
}
