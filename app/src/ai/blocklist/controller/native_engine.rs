//! Which engine answers what the pane sends while offline: the in-process harness, reached through
//! the request path every Agent request takes online, or the external agent, reached through
//! [`super::local_agent`].

use std::collections::HashMap;

use itertools::Itertools as _;
use warp_core::offline::is_offline;
use warp_multi_agent_api::message::Message as MessageKind;
use warpui::{AppContext, ModelContext, SingletonEntity as _};

use super::{BlocklistAIController, RequestInput};
use crate::ai::agent::conversation::{AIConversation, AIConversationId};
use crate::ai::agent::{
    AIAgentActionResultType, AIAgentContext, AIAgentInput, CancellationReason, RenderableAIError,
    TransferShellCommandControlToUserResult,
};
use crate::ai::blocklist::{BlocklistAIHistoryEvent, BlocklistAIHistoryModel};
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

    fn harness_answers_conversation(
        &self,
        conversation_id: AIConversationId,
        ctx: &AppContext,
    ) -> bool {
        is_offline() && !self.external_agent_answers_conversation(conversation_id, ctx)
    }

    /// Whether `conversation_id` has a subtask open that only another prompt can close. The harness
    /// closes a subtask when a request reaches it, and with no request in flight and no call whose
    /// result would start one, none comes on its own.
    pub(crate) fn harness_left_subtask_open(
        &self,
        conversation_id: AIConversationId,
        ctx: &AppContext,
    ) -> bool {
        self.harness_answers_conversation(conversation_id, ctx)
            && BlocklistAIHistoryModel::as_ref(ctx)
                .conversation(&conversation_id)
                .is_some_and(AIConversation::has_active_subagent)
            && !self.has_active_stream_for_conversation(conversation_id, ctx)
            && !self
                .action_model
                .as_ref(ctx)
                .has_unfinished_actions_for_conversation(conversation_id)
    }

    /// How many of the prompts queued behind a command go out together once it ends. Each one
    /// cancels the request before it, and the harness writes a prompt into the conversation only
    /// when it answers it, so the model would never see a prompt sent right before another.
    pub(crate) fn queued_prompts_sent_together(
        &self,
        conversation_id: AIConversationId,
        ctx: &AppContext,
    ) -> usize {
        if self.harness_answers_conversation(conversation_id, ctx) {
            1
        } else {
            usize::MAX
        }
    }

    /// Ends the harness turns that a turn of the external agent on `conversation_id` (`None` for
    /// a new conversation) would otherwise run beside, as a prompt to the harness ends them: that
    /// conversation's and the pane's active conversation's.
    pub(super) fn end_harness_turns_for_local_agent(
        &mut self,
        conversation_id: Option<AIConversationId>,
        ctx: &mut ModelContext<Self>,
    ) {
        let active =
            BlocklistAIHistoryModel::as_ref(ctx).active_conversation_id(self.terminal_surface_id);
        for id in active.into_iter().chain(conversation_id).unique() {
            if self
                .in_flight_response_streams
                .has_active_stream_for_conversation(id, ctx)
            {
                let reason = CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: conversation_id == Some(id),
                };
                self.cancel_conversation_progress(id, reason, ctx);
            }
        }
    }

    /// Ends this pane's harness turn on a conversation another pane opened, as the local agent's
    /// turn is ended: the other pane runs the conversation's turns from then on, and its Stop does
    /// not reach this pane's streams.
    pub(super) fn end_harness_turn_of_transferred_conversation(
        &mut self,
        event: &BlocklistAIHistoryEvent,
        ctx: &mut ModelContext<Self>,
    ) {
        if let BlocklistAIHistoryEvent::ConversationTransferredBetweenTerminalSurfaces {
            conversation_id,
            previous_terminal_surface_id,
            ..
        } = event
            && is_offline()
            && *previous_terminal_surface_id == self.terminal_surface_id
        {
            self.in_flight_response_streams
                .try_cancel_streams_for_conversation(
                    *conversation_id,
                    CancellationReason::ManuallyCancelled,
                    ctx,
                );
        }
    }

    /// Resumes the conversation after the user gave its command back or the command the user held
    /// ended. A second request may not join one in flight, so the resume is then held until that
    /// one ends; see [`Self::send_held_resume`]. None is needed where the request in flight
    /// already tells the agent that the command ended.
    pub(crate) fn resume_once_idle(
        &mut self,
        conversation_id: AIConversationId,
        context: Vec<AIAgentContext>,
        ctx: &mut ModelContext<Self>,
    ) {
        if !self.has_active_stream_for_conversation(conversation_id, ctx) {
            self.resume_conversation(conversation_id, context, ctx);
        } else if !BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .is_some_and(request_in_flight_reports_the_end)
        {
            self.held_resumes.insert(conversation_id, context);
        }
    }

    /// Sends the resume held for the conversation, whose request has ended. It is dropped if the
    /// turn has not `turn_ended`: the user stopped the request or sent another in its place, or
    /// the request left calls, whose results tell the agent how the command stands.
    pub(super) fn send_held_resume(
        &mut self,
        conversation_id: AIConversationId,
        turn_ended: bool,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(context) = self.held_resumes.remove(&conversation_id) else {
            return;
        };
        let resumes_by_itself = self
            .pending_auto_resume_handles
            .contains_key(&conversation_id);
        if turn_ended && !resumes_by_itself && !self.turn_in_flight(conversation_id, ctx) {
            self.resume_conversation(conversation_id, context, ctx);
        }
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

/// Whether the request in flight carries the end of the command the user held, as the result of the
/// call that handed it over.
fn request_in_flight_reports_the_end(conversation: &AIConversation) -> bool {
    conversation
        .all_exchanges()
        .into_iter()
        .filter(|exchange| !exchange.output_status.is_finished())
        .flat_map(|exchange| &exchange.input)
        .filter_map(AIAgentInput::action_result)
        .any(|result| {
            matches!(
                result.result,
                AIAgentActionResultType::TransferShellCommandControlToUser(
                    TransferShellCommandControlToUserResult::CommandFinished { .. }
                )
            )
        })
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
