//! Which engine answers what the pane sends while offline: the in-process harness, reached
//! through the request path every Agent request takes online, or the external agent, reached
//! through [`super::local_agent`].

use warp_core::offline::is_offline;
use warpui::{AppContext, SingletonEntity as _};

use super::{BlocklistAIController, RequestInput};
use crate::ai::agent::AIAgentInput;
use crate::ai::agent::conversation::{AIConversation, AIConversationId};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::native_harness::engine::{AgentEngine, engine_for};

impl BlocklistAIController {
    /// Whether the external agent answers a prompt that starts a new conversation.
    pub(super) fn external_agent_answers_new_conversation(&self, ctx: &AppContext) -> bool {
        self.external_agent_answers(None, ctx)
    }

    /// Whether the external agent answers the next prompt of `conversation_id`.
    pub(super) fn external_agent_answers_conversation(
        &self,
        conversation_id: AIConversationId,
        ctx: &AppContext,
    ) -> bool {
        let conversation = BlocklistAIHistoryModel::as_ref(ctx).conversation(&conversation_id);
        self.external_agent_answers(conversation, ctx)
    }

    /// Whether `request_input` must not be sent. Offline, the request path ends at the harness,
    /// which must not be handed a conversation the external agent answers, nor passive requests,
    /// which the user did not ask for.
    pub(super) fn refuses_request_offline(
        &self,
        request_input: &RequestInput,
        ctx: &AppContext,
    ) -> bool {
        is_offline()
            && (request_input
                .all_inputs()
                .any(AIAgentInput::is_passive_request)
                || self.external_agent_answers_conversation(request_input.conversation_id, ctx))
    }

    fn external_agent_answers(
        &self,
        conversation: Option<&AIConversation>,
        ctx: &AppContext,
    ) -> bool {
        is_offline()
            && engine_for(conversation, &self.local_agent.links, ctx) == AgentEngine::ExternalAgent
    }
}

/// Whether a prompt sent while a command runs is sent as a question about that command. Offline it
/// is sent as a plain prompt: the harness does not take questions about a running command yet,
/// and the subtask opened for one would be left behind.
pub(super) fn prompts_can_ask_about_running_command() -> bool {
    !is_offline()
}

#[cfg(test)]
#[path = "native_engine_tests.rs"]
mod tests;
