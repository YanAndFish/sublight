//! Which engine answers what the pane sends while offline: the in-process harness, reached through
//! the request path every Agent request takes online, or the external agent, reached through
//! [`super::local_agent`].

use std::collections::HashMap;

use warp_core::offline::is_offline;
use warp_multi_agent_api::message::Message as MessageKind;
use warpui::{AppContext, ModelContext, SingletonEntity as _};

use super::{BlocklistAIController, RequestInput};
use crate::ai::agent::conversation::{AIConversation, AIConversationId};
use crate::ai::agent::{AIAgentInput, RenderableAIError};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::native_harness::engine::{AgentEngine, engine_for};

impl BlocklistAIController {
    pub(super) fn external_agent_answers_new_conversation(&self, ctx: &AppContext) -> bool {
        self.external_agent_answers(None, ctx)
    }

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

    /// Retries the conversation's latest turn on the external agent, which answers the
    /// conversation now: the agent is sent the conversation's unanswered prompt again. Without
    /// one, the retry ends at once with a card that says so.
    pub(super) fn retry_on_local_agent(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        let prompt = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .and_then(unanswered_prompt);
        let Some(prompt) = prompt else {
            self.end_retry_with_nothing_to_retry(conversation_id, ctx);
            return;
        };
        // Like a queued prompt, it does not come from the input, so it leaves the draft and the
        // context staged there for the user's next prompt.
        self.send_to_local_agent(
            Some(conversation_id),
            prompt,
            &HashMap::new(),
            /*is_queued_prompt*/ true,
            ctx,
        );
    }

    fn end_retry_with_nothing_to_retry(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        let turn = match self.begin_external_harness_turn(conversation_id, None, ctx) {
            Ok(turn) => turn,
            Err(error) => {
                log::warn!("Could not open a turn for the retry: {error}");
                return;
            }
        };
        let terminal_surface_id = self.terminal_surface_id;
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.mark_response_stream_completed_with_error(
                RenderableAIError::ChatGPTSubscriptionError {
                    code: String::new(),
                    title: "Nothing to retry".to_owned(),
                    message: "This conversation has no unanswered prompt to send to the local \
                              agent again. Send a new prompt instead."
                        .to_owned(),
                    actions: Vec::new(),
                },
                /*recovery_pending*/ false,
                &turn.stream_id,
                conversation_id,
                terminal_surface_id,
                ctx,
            );
        });
    }
}

/// The text of the conversation's last prompt, when nothing has answered it yet.
fn unanswered_prompt(conversation: &AIConversation) -> Option<String> {
    match &conversation.get_root_task()?.messages().last()?.message {
        Some(MessageKind::UserQuery(query)) => Some(query.query.clone()),
        _ => None,
    }
}

/// Whether a prompt sent while a command runs is sent as a question about that command. Offline it
/// is sent as a plain prompt: the harness does not take questions about a running command yet, and
/// the subtask opened for one would be left behind.
pub(super) fn prompts_can_ask_about_running_command() -> bool {
    !is_offline()
}

#[cfg(test)]
#[path = "native_engine_tests.rs"]
mod tests;
