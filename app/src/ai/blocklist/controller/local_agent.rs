//! Runs the prompts typed in a pane's Agent panel on the agent the user installed locally, in
//! place of the server, while the app is offline. The pane's session takes its conversation's
//! follow-ups and cancellations through the external harness sinks, as an external harness does.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use session_sharing_protocol::common::ParticipantId;
use warp_multi_agent_api::{ResponseEvent, response_event};
use warpui::{ModelContext, SingletonEntity as _};

use super::external_harness::ExternalHarnessPrompt;
use super::response_stream::ResponseStreamId;
use super::{
    BlocklistAIController, BlocklistAIControllerEvent, SessionContext, active_base_model_id,
};
use crate::ai::agent::conversation::{AIConversationId, ConversationStatus};
use crate::ai::agent::{
    AIAgentAttachment, CancellationReason, ChatGPTSubscriptionErrorAction,
    ChatGPTSubscriptionErrorActionKind, RenderableAIError,
};
use crate::ai::agent_sdk::driver::harness::ResolvedMCPServers;
use crate::ai::agent_sdk::driver::harness::acp::local::{
    LocalAgentError, LocalAgentEvent, LocalAgentFailure, LocalAgentLaunch, LocalAgentOpening,
    LocalAgentSession, LocalAgentStart, PermissionPrompt, PermissionPrompter, start_local_agent,
};
use crate::ai::blocklist::history_model::{
    BlocklistAIHistoryEvent, BlocklistAIHistoryModel, ConversationStatusUpdate,
};
use crate::terminal::local_shell::LocalShellState;
use crate::workspaces::user_workspaces::ResolvedTeamScope;

/// Where the card for a missing agent sends the user to install it.
const INSTALL_GUIDE_URL: &str = "https://opencode.ai/docs";

/// What the user runs in a terminal to sign the agent in. The app never runs it.
const SIGN_IN_COMMAND: &str = "opencode auth login";

/// Whether Agent-panel prompts go to the local agent instead of the server.
pub(super) fn is_active() -> bool {
    warp_core::offline::is_offline()
}

/// The local agent of one pane.
#[derive(Default)]
pub(super) struct LocalAgentState {
    binding: Option<Binding>,
    /// Numbers the sessions started here, so a replaced session's late events are ignored.
    sessions_started: u64,
    /// Runs in place of the installed agent.
    #[cfg(test)]
    launch: Option<LocalAgentLaunch>,
}

/// The conversation whose turns the pane's local agent runs. It outlives a session that fails or
/// stops, so the end of the turn that session was running is still reported.
struct Binding {
    conversation_id: AIConversationId,
    /// The stream of the conversation's latest turn.
    last_stream: ResponseStreamId,
    /// The number of the session serving the conversation.
    generation: u64,
    /// `None` while the agent is being launched, and once it has stopped.
    session: Option<LocalAgentSession>,
}

impl LocalAgentState {
    pub(super) fn new(ctx: &mut ModelContext<BlocklistAIController>) -> Self {
        let history = BlocklistAIHistoryModel::handle(ctx);
        ctx.subscribe_to_model(&history, |me, _, event, ctx| {
            me.on_history_event_for_local_agent(event, ctx);
        });
        Self::default()
    }
}

impl BlocklistAIController {
    /// Hands a prompt to the local agent: to the session serving `conversation_id` when it still
    /// takes prompts, which joins the prompt to its turn or runs it next, or else to a new turn
    /// on a newly started session. `None` starts a new conversation. Returns whether the prompt
    /// was taken. Only the prompt's text reaches the agent.
    pub(super) fn send_to_local_agent(
        &mut self,
        conversation_id: Option<AIConversationId>,
        query: String,
        additional_attachments: &HashMap<String, AIAgentAttachment>,
        is_queued_prompt: bool,
        ctx: &mut ModelContext<Self>,
    ) -> bool {
        if !additional_attachments.is_empty()
            || !self
                .context_model
                .as_ref(ctx)
                .pending_context_block_ids()
                .is_empty()
        {
            log::warn!("The local agent is sent the prompt's text without its attached context");
        }
        let Some(stream_id) = conversation_id
            .and_then(|conversation_id| self.send_follow_up_to_local_agent(conversation_id, &query))
            .or_else(|| self.start_local_agent_turn(conversation_id, query, ctx))
        else {
            return false;
        };
        if !is_queued_prompt {
            self.context_model.update(ctx, |context_model, ctx| {
                context_model.reset_context_to_default(ctx);
            });
        }
        let scope = ResolvedTeamScope::from_scope(&self.team_context(ctx));
        ctx.emit(BlocklistAIControllerEvent::SentRequest {
            contains_user_query: true,
            is_queued_prompt,
            model_id: active_base_model_id(&scope, self.terminal_surface_id, ctx),
            stream_id,
        });
        ctx.dispatch_global_action("workspace:save_app", ());
        true
    }

    /// Whether a cancellation of `conversation_id` for `reason` is left to the local agent: a
    /// follow-up joins the agent's turn or waits for it to end, so it must not interrupt it.
    pub(super) fn local_agent_keeps_turn(
        &self,
        conversation_id: AIConversationId,
        reason: CancellationReason,
    ) -> bool {
        is_active()
            && reason
                == (CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: true,
                })
            && self.bound_local_agent_conversation() == Some(conversation_id)
    }

    /// Hands a cancellation of `stream_id` to the local agent when the stream is a turn of the
    /// conversation it drives: such a turn has no server stream to cancel. Returns whether the
    /// cancellation was the local agent's to handle.
    pub(super) fn cancel_local_agent_stream(
        &self,
        stream_id: &ResponseStreamId,
        reason: CancellationReason,
        ctx: &mut ModelContext<Self>,
    ) -> bool {
        let Some(conversation_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation_for_response_stream(stream_id)
            .filter(|id| is_active() && self.bound_local_agent_conversation() == Some(*id))
        else {
            return false;
        };
        self.local_agent_keeps_turn(conversation_id, reason)
            || self.cancel_via_external_harness(conversation_id, ctx)
    }

    /// Ends the local agent's turn on `stream_id` with the card for `failure`.
    pub(in crate::ai) fn fail_local_agent_turn(
        &mut self,
        stream_id: &ResponseStreamId,
        failure: LocalAgentFailure,
        ctx: &mut ModelContext<Self>,
    ) {
        let history = BlocklistAIHistoryModel::handle(ctx);
        let Some(conversation_id) = history
            .as_ref(ctx)
            .conversation_for_response_stream(stream_id)
        else {
            log::warn!("No conversation for the local agent's response stream {stream_id:?}");
            return;
        };
        let terminal_surface_id = self.terminal_surface_id;
        history.update(ctx, |history, ctx| {
            history.mark_response_stream_completed_with_error(
                error_card(failure),
                /*recovery_pending*/ false,
                stream_id,
                conversation_id,
                terminal_surface_id,
                ctx,
            );
        });
    }

    fn bound_local_agent_conversation(&self) -> Option<AIConversationId> {
        self.local_agent
            .binding
            .as_ref()
            .map(|binding| binding.conversation_id)
    }

    /// Hands `query` to the session serving `conversation_id`, if it still takes prompts.
    /// Returns the stream of the conversation's latest turn.
    fn send_follow_up_to_local_agent(
        &self,
        conversation_id: AIConversationId,
        query: &str,
    ) -> Option<ResponseStreamId> {
        let binding = self
            .local_agent
            .binding
            .as_ref()
            .filter(|binding| binding.conversation_id == conversation_id)?;
        let prompt = ExternalHarnessPrompt {
            text: query.to_owned(),
            attachments: Vec::new(),
            participant_id: ParticipantId::new(),
            base: None,
            accepted: None,
        };
        self.external_harness_prompt_sink
            .as_ref()?
            .try_send(prompt)
            .ok()?;
        Some(binding.last_stream.clone())
    }

    /// Opens a turn for `query` on `conversation_id`, or on a new conversation for `None`, shows
    /// the prompt in it, and starts a session to run it. Returns the turn's stream.
    fn start_local_agent_turn(
        &mut self,
        conversation_id: Option<AIConversationId>,
        query: String,
        ctx: &mut ModelContext<Self>,
    ) -> Option<ResponseStreamId> {
        let conversation_id = match conversation_id {
            Some(conversation_id) => conversation_id,
            None => self.start_new_conversation_for_request(ctx).id(),
        };
        let Some(conversation) =
            BlocklistAIHistoryModel::as_ref(ctx).conversation(&conversation_id)
        else {
            log::warn!("No conversation {conversation_id:?} for the local agent's prompt");
            return None;
        };
        // A conversation whose root task no turn has created yet gets it from the opening.
        let root_task_id = conversation
            .get_root_task()
            .and_then(|task| task.source())
            .map(|_| conversation.get_root_task_id().to_string());

        self.take_over_local_agent(conversation_id, ctx);
        self.native_prompt_conversation_id = Some(conversation_id);
        let turn = match self.begin_external_harness_turn(conversation_id, None, ctx) {
            Ok(turn) => turn,
            Err(error) => {
                log::warn!("Could not open a turn for the local agent: {error}");
                return None;
            }
        };
        let mcp = ResolvedMCPServers::default();
        let mut opening = LocalAgentOpening::new(root_task_id, &turn.request_id, &query, &mcp);
        self.apply_external_harness_event(
            &turn.stream_id,
            ResponseEvent {
                r#type: Some(response_event::Type::ClientActions(
                    response_event::ClientActions {
                        actions: std::mem::take(&mut opening.actions),
                    },
                )),
            },
            ctx,
        );
        self.local_agent.sessions_started += 1;
        let generation = self.local_agent.sessions_started;
        let stream_id = turn.stream_id.clone();
        self.local_agent.binding = Some(Binding {
            conversation_id,
            last_stream: stream_id.clone(),
            generation,
            session: None,
        });

        if SessionContext::from_session(self.active_session.as_ref(ctx), ctx).is_remote() {
            self.fail_local_agent_turn(&stream_id, LocalAgentFailure::RemoteSession, ctx);
            return Some(stream_id);
        }
        let (prompt_sink, follow_ups) = async_channel::unbounded();
        let (cancel_sink, cancels) = async_channel::unbounded();
        self.set_external_harness_prompt_sink(prompt_sink, ctx);
        self.set_external_harness_cancel_sink(cancel_sink);
        let launch = self.local_agent_launch(ctx);
        ctx.spawn(launch, move |me, launch, ctx| {
            let start = LocalAgentStart {
                launch,
                conversation_id,
                opening,
                resume_session_id: None,
                prompt_text: query,
                turn,
                follow_ups,
                cancels,
                mcp,
                model_config: None,
                permissions: Arc::new(NoPermissionPrompts),
            };
            me.run_local_agent_session(generation, start, ctx);
        });
        Some(stream_id)
    }

    /// Clears the pane for a turn on `conversation_id`: the session running so far is stopped,
    /// and a turn it was running ends cancelled, as when a prompt cuts a turn short.
    fn take_over_local_agent(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(previous) = self.local_agent.binding.take() else {
            return;
        };
        self.release_external_harness_sinks();
        let is_running = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&previous.conversation_id)
            .is_some_and(|conversation| is_turn_running(conversation.status()));
        if is_running {
            let reason = CancellationReason::FollowUpSubmitted {
                is_for_same_conversation: previous.conversation_id == conversation_id,
            };
            self.cancel_external_harness_turn(&previous.last_stream, reason, ctx);
            ctx.emit(BlocklistAIControllerEvent::FinishedReceivingOutput {
                stream_id: previous.last_stream,
                conversation_id: previous.conversation_id,
            });
        }
    }

    /// What the next session runs: the installed agent, in the pane's working directory, with
    /// the user's interactive `PATH`.
    fn local_agent_launch(
        &self,
        ctx: &mut ModelContext<Self>,
    ) -> BoxFuture<'static, LocalAgentLaunch> {
        #[cfg(test)]
        if let Some(launch) = &self.local_agent.launch {
            return futures::future::ready(launch.clone()).boxed();
        }
        let cwd = self
            .active_session
            .as_ref(ctx)
            .current_working_directory()
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let path_env = LocalShellState::handle(ctx)
            .update(ctx, |shell, ctx| shell.get_interactive_path_env_var(ctx));
        async move { LocalAgentLaunch::opencode(cwd, path_env.await) }.boxed()
    }

    /// Starts the session numbered `generation`, unless the pane has moved on while its launch
    /// was being prepared.
    fn run_local_agent_session(
        &mut self,
        generation: u64,
        start: LocalAgentStart,
        ctx: &mut ModelContext<Self>,
    ) {
        if self
            .local_agent
            .binding
            .as_ref()
            .is_none_or(|binding| binding.generation != generation)
        {
            return;
        }
        let session = start_local_agent(start, ctx);
        ctx.spawn_stream_local(
            session.events.clone(),
            move |me, event, ctx| me.on_local_agent_event(generation, event, ctx),
            |_, _| {},
        );
        if let Some(binding) = &mut self.local_agent.binding {
            binding.session = Some(session);
        }
    }

    fn on_local_agent_event(
        &mut self,
        generation: u64,
        event: LocalAgentEvent,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(binding) = self
            .local_agent
            .binding
            .as_mut()
            .filter(|binding| binding.generation == generation)
        else {
            return;
        };
        match event {
            LocalAgentEvent::SessionOpened {
                session_id,
                resumed,
            } => {
                let pid = binding.session.as_ref().and_then(LocalAgentSession::pid);
                log::info!(
                    "The local agent (pid {pid:?}) opened session {session_id} (resumed: {resumed})"
                );
            }
            LocalAgentEvent::Failed(error) => {
                let stream_id = binding.last_stream.clone();
                binding.session = None;
                self.release_external_harness_sinks();
                self.fail_local_agent_turn(&stream_id, LocalAgentFailure::Start(error), ctx);
            }
            LocalAgentEvent::Stopped => {
                binding.session = None;
                self.release_external_harness_sinks();
            }
        }
    }

    fn on_history_event_for_local_agent(
        &mut self,
        event: &BlocklistAIHistoryEvent,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(binding) = &mut self.local_agent.binding else {
            return;
        };
        let bound = binding.conversation_id;
        match event {
            BlocklistAIHistoryEvent::AppendedExchange {
                conversation_id,
                response_stream_id: Some(stream_id),
                ..
            } if *conversation_id == bound => binding.last_stream = stream_id.clone(),
            BlocklistAIHistoryEvent::UpdatedConversationStatus {
                conversation_id,
                update: ConversationStatusUpdate::Changed { prev_status },
                new_status,
                ..
            } if *conversation_id == bound
                && is_turn_running(prev_status)
                && !is_turn_running(new_status) =>
            {
                ctx.emit(BlocklistAIControllerEvent::FinishedReceivingOutput {
                    stream_id: binding.last_stream.clone(),
                    conversation_id: bound,
                });
            }
            BlocklistAIHistoryEvent::DeletedConversation {
                conversation_id, ..
            }
            | BlocklistAIHistoryEvent::RemoveConversation {
                conversation_id, ..
            } if *conversation_id == bound => self.unbind_local_agent(),
            BlocklistAIHistoryEvent::ClearedConversationsForTerminalSurface {
                cleared_conversation_ids,
                ..
            } if cleared_conversation_ids.contains(&bound) => self.unbind_local_agent(),
            _ => {}
        }
    }

    /// Stops the pane's session and forgets its conversation.
    fn unbind_local_agent(&mut self) {
        self.local_agent.binding = None;
        self.native_prompt_conversation_id = None;
        self.release_external_harness_sinks();
    }
}

/// Whether the agent is still working on the conversation's turn, or waiting on the user to let
/// it go on.
fn is_turn_running(status: &ConversationStatus) -> bool {
    status.is_in_progress() || status.is_blocked()
}

/// The card a failed turn ends with: a title, a sentence or two, and at most two actions.
fn error_card(failure: LocalAgentFailure) -> RenderableAIError {
    let (title, message, actions) = match failure {
        LocalAgentFailure::Start(LocalAgentError::NotInstalled { program }) => (
            "Local agent not found",
            format!(
                "The `{program}` program was not found on your PATH. Install it, then send the \
                 prompt again."
            ),
            vec![ChatGPTSubscriptionErrorAction {
                kind: ChatGPTSubscriptionErrorActionKind::OpenUrl {
                    url: INSTALL_GUIDE_URL.to_owned(),
                },
                label: "Open install guide".to_owned(),
            }],
        ),
        LocalAgentFailure::Start(LocalAgentError::AuthRequired) => (
            "Sign-in required",
            format!(
                "The local agent asks you to sign in first. Run `{SIGN_IN_COMMAND}` in a \
                 terminal, then send the prompt again."
            ),
            vec![ChatGPTSubscriptionErrorAction {
                kind: ChatGPTSubscriptionErrorActionKind::CopyText {
                    text: SIGN_IN_COMMAND.to_owned(),
                },
                label: "Copy command".to_owned(),
            }],
        ),
        LocalAgentFailure::Start(LocalAgentError::Spawn(detail)) => {
            ("The local agent could not be started", detail, Vec::new())
        }
        LocalAgentFailure::Start(LocalAgentError::Handshake(detail)) => {
            ("The local agent did not open a session", detail, Vec::new())
        }
        LocalAgentFailure::Turn(detail) => ("The local agent stopped", detail, Vec::new()),
        LocalAgentFailure::RemoteSession => (
            "Not available in remote sessions",
            "The local agent runs on this computer, so it cannot work in a session on another \
             host. Use it from a local session."
                .to_owned(),
            Vec::new(),
        ),
    };
    RenderableAIError::ChatGPTSubscriptionError {
        code: String::new(),
        title: title.to_owned(),
        message,
        actions,
    }
}

/// Declines every permission request, which the agent sees as `cancelled`, until permission
/// prompts can be shown.
struct NoPermissionPrompts;

#[async_trait]
impl PermissionPrompter for NoPermissionPrompts {
    async fn ask(&self, _: AIConversationId, prompt: PermissionPrompt) -> Option<String> {
        log::warn!(
            "Declined the local agent's permission request: {}",
            prompt.title
        );
        None
    }

    fn clear(&self, _: AIConversationId) {}
}

#[cfg(test)]
#[path = "local_agent_tests.rs"]
mod tests;
