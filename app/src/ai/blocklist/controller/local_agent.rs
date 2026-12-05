//! Runs the prompts typed in a pane's Agent panel on the agent the user installed locally, in
//! place of the server, while the app is offline. The pane's session takes its conversation's
//! follow-ups and cancellations through the external harness sinks, as an external harness does.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use session_sharing_protocol::common::ParticipantId;
use warp_core::brand::PRODUCT_NAME;
use warp_multi_agent_api::{ResponseEvent, response_event};
use warpui::{AppContext, ModelContext, ModelHandle, SingletonEntity as _};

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
use crate::ai::agent_sdk::driver::harness::acp::local::link::{EndedTurns, SessionLinks};
use crate::ai::agent_sdk::driver::harness::acp::local::mcp::configured_mcp_servers;
use crate::ai::agent_sdk::driver::harness::acp::local::options::{LocalAgentOptions, OptionsState};
use crate::ai::agent_sdk::driver::harness::acp::local::{
    ChoiceOutcome, LocalAgentError, LocalAgentEvent, LocalAgentFailure, LocalAgentLaunch,
    LocalAgentOpening, LocalAgentSession, LocalAgentStart, PermissionPrompt, PermissionPrompter,
    start_local_agent,
};
use crate::ai::blocklist::external_permission::{
    ExternalPermissionEvent, ExternalPermissionRequests, PermissionAnswer,
};
use crate::ai::blocklist::history_model::{
    BlocklistAIHistoryEvent, BlocklistAIHistoryModel, ConversationStatusUpdate,
};
use crate::ai::blocklist::{QueuedQuery, QueuedQueryModel};
use crate::terminal::local_shell::LocalShellState;
use crate::workspaces::user_workspaces::ResolvedTeamScope;

/// The installation guide of the agent the app runs.
const INSTALL_GUIDE_URL: &str = "https://opencode.ai/docs";

/// What the user runs in a terminal to sign the agent in. The app never runs it.
const SIGN_IN_COMMAND: &str = "opencode auth login";

/// Built-in slash commands that OpenCode runs detached from the ACP prompt turn (returning
/// `end_turn` immediately with no `session/update`s, or failing without output), leaving the
/// Agent panel empty and the session unclosed. `/compact` is excluded because it reports its
/// progress over ACP.
const DETACHED_SLASH_COMMANDS: &[&str] = &["/init", "/review", "/goal", "/automation"];

/// Returns the matching detached slash command (e.g. `"/review"`) if `query` invokes one.
/// OpenCode trims leading whitespace, matches command names case-sensitively, and splits the
/// command from its arguments on whitespace, so paths like `/init/foo` pass through.
fn detached_slash_command(query: &str) -> Option<&'static str> {
    let token = query.split_whitespace().next()?;
    DETACHED_SLASH_COMMANDS
        .iter()
        .copied()
        .find(|&command| command == token)
}

/// Whether Agent-panel prompts go to the local agent instead of the server.
pub(super) fn is_active() -> bool {
    warp_core::offline::is_offline()
}

/// The local agent of one pane.
pub(super) struct LocalAgentState {
    binding: Option<Binding>,
    /// The agent's permission requests waiting on the user.
    permissions: ModelHandle<ExternalPermissionRequests>,
    /// The settings the agent offers each conversation, and the user's choices among them.
    options: ModelHandle<LocalAgentOptions>,
    /// Numbers the sessions started here, so a replaced session's late events are ignored.
    sessions_started: u64,
    links: SessionLinks,
    /// Runs in place of the installed agent.
    #[cfg(test)]
    launch: Option<LocalAgentLaunch>,
    /// The MCP servers handed to the agent that runs in place of the installed one.
    #[cfg(test)]
    mcp: HashMap<String, crate::ai::mcp::JSONMCPServer>,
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
    ended_turns: EndedTurns,
}

impl LocalAgentState {
    pub(super) fn new(ctx: &mut ModelContext<BlocklistAIController>) -> Self {
        let history = BlocklistAIHistoryModel::handle(ctx);
        ctx.subscribe_to_model(&history, |me, _, event, ctx| {
            me.on_history_event_for_local_agent(event, ctx);
        });
        let permissions = ctx.add_model(|_| ExternalPermissionRequests::default());
        ctx.subscribe_to_model(&permissions, |me, _, event, ctx| match event {
            ExternalPermissionEvent::Changed(conversation_id) => {
                me.show_permission_wait_in_status(*conversation_id, ctx);
            }
        });
        Self {
            binding: None,
            permissions,
            options: LocalAgentOptions::store(ctx),
            sessions_started: 0,
            links: SessionLinks::in_app_state(),
            #[cfg(test)]
            launch: None,
            #[cfg(test)]
            mcp: HashMap::new(),
        }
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
        let Some(stream_id) = (match detached_slash_command(&query) {
            Some(command) => {
                self.reject_detached_slash_command(conversation_id, query, command, ctx)
            }
            None => conversation_id
                .and_then(|conversation_id| {
                    self.send_follow_up_to_local_agent(conversation_id, &query)
                })
                .or_else(|| self.start_local_agent_turn(conversation_id, query, ctx)),
        }) else {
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

    pub(in crate::ai) fn external_permission_requests(
        &self,
    ) -> &ModelHandle<ExternalPermissionRequests> {
        &self.local_agent.permissions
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

    /// Echoes `query` into `conversation_id` (or a new conversation) and ends the turn immediately
    /// with an error card, without starting or messaging the local agent. An idle session bound to
    /// `conversation_id` is kept alive for the next prompt; a running turn or another
    /// conversation's session is released first.
    fn reject_detached_slash_command(
        &mut self,
        conversation_id: Option<AIConversationId>,
        query: String,
        command: &str,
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
        let root_task_id = conversation
            .get_root_task()
            .and_then(|task| task.source())
            .map(|_| conversation.get_root_task_id().to_string());

        let keep_live_session = self.local_agent.binding.as_ref().is_some_and(|binding| {
            binding.conversation_id == conversation_id && binding.session.is_some()
        }) && !is_turn_running_in(conversation_id, ctx);

        if !keep_live_session {
            let reason = CancellationReason::FollowUpSubmitted {
                is_for_same_conversation: self.bound_local_agent_conversation()
                    == Some(conversation_id),
            };
            self.release_local_agent(reason, ctx);
            self.native_prompt_conversation_id = Some(conversation_id);
        }

        let turn = match self.begin_external_harness_turn(conversation_id, None, ctx) {
            Ok(turn) => turn,
            Err(error) => {
                log::warn!("Could not open a turn for the local agent: {error}");
                return None;
            }
        };
        let mut opening = LocalAgentOpening::new(
            root_task_id,
            &turn.request_id,
            &query,
            &ResolvedMCPServers::default(),
        );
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
        let stream_id = turn.stream_id;
        if !keep_live_session {
            self.local_agent.sessions_started += 1;
            let generation = self.local_agent.sessions_started;
            self.local_agent.binding = Some(Binding {
                conversation_id,
                last_stream: stream_id.clone(),
                generation,
                session: None,
                ended_turns: EndedTurns::default(),
            });
        }
        self.fail_local_agent_turn(
            &stream_id,
            LocalAgentFailure::UnsupportedSlashCommand {
                command: command.to_owned(),
            },
            ctx,
        );
        Some(stream_id)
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

        let reason = CancellationReason::FollowUpSubmitted {
            is_for_same_conversation: self.bound_local_agent_conversation()
                == Some(conversation_id),
        };
        self.release_local_agent(reason, ctx);
        self.native_prompt_conversation_id = Some(conversation_id);
        let turn = match self.begin_external_harness_turn(conversation_id, None, ctx) {
            Ok(turn) => turn,
            Err(error) => {
                log::warn!("Could not open a turn for the local agent: {error}");
                return None;
            }
        };
        let mcp = self.local_agent_mcp_servers(ctx);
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
            ended_turns: EndedTurns::default(),
        });

        if SessionContext::from_session(self.active_session.as_ref(ctx), ctx).is_remote() {
            self.fail_local_agent_turn(&stream_id, LocalAgentFailure::RemoteSession, ctx);
            return Some(stream_id);
        }
        let (prompt_sink, follow_ups) = async_channel::unbounded();
        let (cancel_sink, cancels) = async_channel::unbounded();
        self.set_external_harness_prompt_sink(prompt_sink, ctx);
        self.set_external_harness_cancel_sink(cancel_sink);
        let link = self.local_agent.links.load(conversation_id);
        // The session is handed the link as it was: the turn opening now has not changed it yet.
        self.mark_local_agent_turn_open(conversation_id);
        let (choice_sink, choices) = async_channel::unbounded();
        let fresh = link.is_none();
        self.change_local_agent_options(ctx, |options| {
            options.start_session(conversation_id, fresh, choice_sink);
        });
        let launch = self.local_agent_launch(ctx);
        ctx.spawn(launch, move |me, launch, ctx| {
            let (asks, asked) = async_channel::unbounded();
            ctx.spawn_stream_local(
                asked,
                move |me, ask, ctx| me.ask_local_agent_permission(generation, ask, ctx),
                |_, _| {},
            );
            let start = LocalAgentStart {
                launch,
                conversation_id,
                opening,
                link,
                prompt_text: query,
                turn,
                follow_ups,
                cancels,
                mcp,
                choices,
                permissions: Arc::new(PanePermissionPrompter { asks }),
            };
            me.run_local_agent_session(generation, start, ctx);
        });
        Some(stream_id)
    }

    /// Stops the pane's session and forgets its conversation. A session let go no longer changes
    /// the conversation, so its running turn is ended here, cancelled for `reason`, and the rows
    /// it showed for the follow-ups it held are removed: those follow-ups go with the session.
    fn release_local_agent(&mut self, reason: CancellationReason, ctx: &mut ModelContext<Self>) {
        let Some(binding) = self.local_agent.binding.take() else {
            return;
        };
        let conversation_id = binding.conversation_id;
        self.native_prompt_conversation_id = None;
        self.release_external_harness_sinks();
        self.clear_local_agent_permissions(conversation_id, ctx);
        self.change_local_agent_options(ctx, |options| options.end_session(conversation_id));
        QueuedQueryModel::handle(ctx).update(ctx, |queue, ctx| {
            let shown: Vec<_> = queue
                .queue(conversation_id)
                .iter()
                .filter(|row| row.shared_session_prompt().is_some())
                .map(QueuedQuery::id)
                .collect();
            for query_id in shown {
                queue.remove_fired_row(conversation_id, query_id, ctx);
            }
        });
        if is_turn_running_in(conversation_id, ctx) {
            self.cancel_external_harness_turn(&binding.last_stream, reason, ctx);
            ctx.emit(BlocklistAIControllerEvent::FinishedReceivingOutput {
                stream_id: binding.last_stream,
                conversation_id,
            });
        }
    }

    /// The MCP servers the next session is handed: those the app runs for the pane's working
    /// directory.
    fn local_agent_mcp_servers(&self, ctx: &AppContext) -> ResolvedMCPServers {
        #[cfg(test)]
        if self.local_agent.launch.is_some() {
            return ResolvedMCPServers {
                configs: self.local_agent.mcp.clone(),
                ..Default::default()
            };
        }
        configured_mcp_servers(&self.local_agent_cwd(ctx), ctx)
    }

    fn local_agent_cwd(&self, ctx: &AppContext) -> PathBuf {
        self.active_session
            .as_ref(ctx)
            .current_working_directory()
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .unwrap_or_default()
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
        let cwd = self.local_agent_cwd(ctx);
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
        let conversation_id = start.conversation_id;
        let session = start_local_agent(start, ctx);
        ctx.spawn_stream_local(
            session.events.clone(),
            move |me, event, ctx| me.on_local_agent_event(generation, conversation_id, event, ctx),
            |_, _| {},
        );
        if let Some(binding) = &mut self.local_agent.binding {
            binding.session = Some(session);
        }
    }

    /// Handles an event of the session numbered `generation`, started for `conversation_id`.
    /// Every event of a session the pane has moved on from is dropped, its settings included: a
    /// choice such a session settled stays chosen, and the conversation's next session is sent
    /// it again.
    fn on_local_agent_event(
        &mut self,
        generation: u64,
        conversation_id: AIConversationId,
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
            LocalAgentEvent::Options(options) => {
                self.change_local_agent_options(ctx, |state| {
                    state.announce(conversation_id, options);
                });
            }
            LocalAgentEvent::ChoiceSettled { choice, outcome } => {
                match &outcome {
                    ChoiceOutcome::Applied => {}
                    ChoiceOutcome::NotOffered => log::warn!(
                        "The local agent's session does not offer {:?} {:?}",
                        choice.category,
                        choice.value.value
                    ),
                    ChoiceOutcome::Refused(reason) => log::warn!(
                        "The local agent refused {:?} {:?}: {reason}",
                        choice.category,
                        choice.value.value
                    ),
                }
                self.change_local_agent_options(ctx, |state| {
                    state.settle(conversation_id, &choice);
                });
            }
            LocalAgentEvent::SessionOpened {
                link,
                outcome,
                options,
            } => {
                let pid = binding.session.as_ref().and_then(LocalAgentSession::pid);
                log::info!(
                    "The local agent (pid {pid:?}) opened session {} ({outcome:?})",
                    link.session_id
                );
                // The session was opened for a prompt, whose turn no listing has followed yet.
                self.local_agent
                    .links
                    .save(conversation_id, &link.with_turn_open());
                if let Some(options) = options {
                    self.change_local_agent_options(ctx, |state| {
                        state.announce(conversation_id, options);
                    });
                }
            }
            LocalAgentEvent::Linked { link, after_turn } => {
                let link = binding.ended_turns.listed(
                    link,
                    after_turn,
                    is_turn_running_in(conversation_id, ctx),
                );
                self.local_agent.links.save(conversation_id, &link);
            }
            LocalAgentEvent::Failed(error) => {
                let stream_id = binding.last_stream.clone();
                binding.session = None;
                self.release_external_harness_sinks();
                self.change_local_agent_options(ctx, |state| state.end_session(conversation_id));
                self.fail_local_agent_turn(&stream_id, LocalAgentFailure::Start(error), ctx);
            }
            LocalAgentEvent::Stopped => {
                binding.session = None;
                self.release_external_harness_sinks();
                self.change_local_agent_options(ctx, |state| state.end_session(conversation_id));
            }
        }
    }

    /// Marks the conversation's link with a turn that started, until the agent's listing after
    /// the turn clears it.
    fn mark_local_agent_turn_open(&self, conversation_id: AIConversationId) {
        if let Some(link) = self
            .local_agent
            .links
            .load(conversation_id)
            .filter(|link| !link.turn_open)
        {
            self.local_agent
                .links
                .save(conversation_id, &link.with_turn_open());
        }
    }

    fn change_local_agent_options(
        &self,
        ctx: &mut ModelContext<Self>,
        change: impl FnOnce(&mut OptionsState),
    ) {
        self.local_agent
            .options
            .update(ctx, |options, ctx| options.change(ctx, change));
    }

    fn on_history_event_for_local_agent(
        &mut self,
        event: &BlocklistAIHistoryEvent,
        ctx: &mut ModelContext<Self>,
    ) {
        if let BlocklistAIHistoryEvent::DeletedConversation {
            conversation_id, ..
        } = event
        {
            self.local_agent.links.forget(*conversation_id);
            let conversation_id = *conversation_id;
            self.change_local_agent_options(ctx, |options| options.forget(conversation_id));
        }
        if let BlocklistAIHistoryEvent::UpdatedConversationStatus {
            conversation_id,
            update: ConversationStatusUpdate::Changed { prev_status },
            new_status,
            ..
        } = event
            && self.bound_local_agent_conversation() == Some(*conversation_id)
            && !is_turn_running(prev_status)
            && is_turn_running(new_status)
        {
            self.mark_local_agent_turn_open(*conversation_id);
        }
        let surface = self.terminal_surface_id;
        let Some(binding) = &mut self.local_agent.binding else {
            return;
        };
        let bound = binding.conversation_id;
        match event {
            BlocklistAIHistoryEvent::AppendedExchange {
                conversation_id,
                exchange_id,
                is_hidden,
                response_stream_id: Some(stream_id),
                ..
            } if *conversation_id == bound => {
                binding.last_stream = stream_id.clone();
                if !is_hidden {
                    self.local_agent
                        .permissions
                        .update(ctx, |permissions, ctx| {
                            permissions.show_in_exchange(bound, *exchange_id, ctx);
                        });
                }
            }
            BlocklistAIHistoryEvent::UpdatedConversationStatus {
                conversation_id,
                update: ConversationStatusUpdate::Changed { prev_status },
                new_status,
                ..
            } if *conversation_id == bound
                && is_turn_running(prev_status)
                && !is_turn_running(new_status) =>
            {
                let turn = binding.ended_turns.count();
                if let Some(session) = &binding.session {
                    session.note_turn_ended(turn);
                }
                ctx.emit(BlocklistAIControllerEvent::FinishedReceivingOutput {
                    stream_id: binding.last_stream.clone(),
                    conversation_id: bound,
                });
            }
            // Each new stream of a turn marks the conversation in progress, though the agent may
            // still be waiting on the user.
            BlocklistAIHistoryEvent::UpdatedConversationStatus {
                conversation_id,
                new_status: ConversationStatus::InProgress,
                ..
            } if *conversation_id == bound => self.show_permission_wait_in_status(bound, ctx),
            BlocklistAIHistoryEvent::DeletedConversation {
                conversation_id, ..
            }
            | BlocklistAIHistoryEvent::RemoveConversation {
                conversation_id, ..
            } if *conversation_id == bound => {
                self.release_local_agent(CancellationReason::ManuallyCancelled, ctx);
            }
            BlocklistAIHistoryEvent::ClearedConversationsForTerminalSurface {
                cleared_conversation_ids,
                ..
            } if cleared_conversation_ids.contains(&bound) => {
                self.release_local_agent(CancellationReason::ManuallyCancelled, ctx);
            }
            // The pane the conversation moved to shows none of this pane's permission requests,
            // and runs the conversation's next turn on a session of its own.
            BlocklistAIHistoryEvent::ConversationTransferredBetweenTerminalSurfaces {
                conversation_id,
                previous_terminal_surface_id,
                ..
            } if *conversation_id == bound && *previous_terminal_surface_id == surface => {
                self.release_local_agent(CancellationReason::ManuallyCancelled, ctx);
            }
            _ => {}
        }
    }

    /// Puts a permission request of the session numbered `generation` to the user, in the block
    /// of the conversation's latest exchange. A request from a session the pane has moved on from
    /// is dropped, which answers it `cancelled`.
    fn ask_local_agent_permission(
        &mut self,
        generation: u64,
        ask: PermissionAsk,
        ctx: &mut ModelContext<Self>,
    ) {
        let PermissionAsk {
            conversation_id,
            prompt,
            reply,
        } = ask;
        let is_current_session = self.local_agent.binding.as_ref().is_some_and(|binding| {
            binding.generation == generation && binding.conversation_id == conversation_id
        });
        if !is_current_session {
            return;
        }
        let Some(exchange_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .and_then(|conversation| conversation.latest_visible_exchange())
            .map(|exchange| exchange.id)
        else {
            return;
        };
        let answer = self
            .local_agent
            .permissions
            .update(ctx, |permissions, ctx| {
                permissions.ask(conversation_id, exchange_id, prompt, ctx)
            });
        // A request the agent has stopped waiting for is withdrawn when its answer drops here.
        let _ = reply.send(answer);
    }

    fn clear_local_agent_permissions(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        self.local_agent
            .permissions
            .update(ctx, |permissions, ctx| {
                permissions.clear(conversation_id, ctx);
            });
    }

    /// Marks a running turn blocked while the agent waits on the user, and in progress again once
    /// it no longer does.
    fn show_permission_wait_in_status(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        let waiting_on = self
            .local_agent
            .permissions
            .as_ref(ctx)
            .current(conversation_id)
            .map(|request| request.prompt.title.clone());
        let history = BlocklistAIHistoryModel::handle(ctx);
        let Some(status) = history
            .as_ref(ctx)
            .conversation(&conversation_id)
            .map(|conversation| conversation.status())
        else {
            return;
        };
        let status = match (waiting_on, status) {
            (Some(title), ConversationStatus::InProgress) => ConversationStatus::Blocked {
                blocked_action: if title.is_empty() {
                    "Needs your permission".to_owned()
                } else {
                    format!("Needs your permission: {title}")
                },
            },
            (None, ConversationStatus::Blocked { .. }) => ConversationStatus::InProgress,
            _ => return,
        };
        let terminal_surface_id = self.terminal_surface_id;
        history.update(ctx, |history, ctx| {
            history.update_conversation_status(terminal_surface_id, conversation_id, status, ctx);
        });
    }
}

/// Whether the agent is still working on the conversation's turn, or waiting on the user to let
/// it go on.
fn is_turn_running(status: &ConversationStatus) -> bool {
    status.is_in_progress() || status.is_blocked()
}

fn is_turn_running_in(conversation_id: AIConversationId, ctx: &AppContext) -> bool {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&conversation_id)
        .is_some_and(|conversation| is_turn_running(conversation.status()))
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
        LocalAgentFailure::Turn(detail) => (
            "The local agent did not finish this turn",
            detail,
            Vec::new(),
        ),
        LocalAgentFailure::RemoteSession => (
            "Not available in remote sessions",
            "The local agent runs on this computer, so it cannot work in a session on another \
             host. Use it from a local session."
                .to_owned(),
            Vec::new(),
        ),
        LocalAgentFailure::UnsupportedSlashCommand { command } => (
            "Slash command not supported",
            format!(
                "`{command}` is not supported in {PRODUCT_NAME}'s Agent panel because the local \
                 agent does not stream its output over ACP. Ask the local agent in plain language \
                 instead, or run `{command}` in its own CLI."
            ),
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

/// A permission request on its way to the pane, which replies with the user's answer.
struct PermissionAsk {
    conversation_id: AIConversationId,
    prompt: PermissionPrompt,
    reply: oneshot::Sender<PermissionAnswer>,
}

/// Asks the user about a session's permission requests, in order, through the pane.
struct PanePermissionPrompter {
    asks: async_channel::Sender<PermissionAsk>,
}

impl PermissionPrompter for PanePermissionPrompter {
    fn ask(
        &self,
        conversation_id: AIConversationId,
        prompt: PermissionPrompt,
    ) -> BoxFuture<'static, Option<String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.asks.try_send(PermissionAsk {
            conversation_id,
            prompt,
            reply,
        });
        async move { answer.await.ok()?.chosen().await }.boxed()
    }
}

#[cfg(test)]
#[path = "local_agent_tests.rs"]
mod tests;
