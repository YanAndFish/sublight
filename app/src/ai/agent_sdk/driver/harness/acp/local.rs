//! Runs the agent the user installed locally (`opencode acp`) as a child process speaking ACP over
//! its stdio, and drives its prompt turns into a native conversation through [`TurnDriver`]. No
//! server is involved: the conversation is never registered remotely, nothing is uploaded, and
//! turn telemetry goes nowhere.
//!
//! The agent does its own file I/O and runs its own commands, so the client offers it neither `fs`
//! methods nor terminals. The one request it answers is `session/request_permission`, which always
//! goes to the user through a [`PermissionPrompter`]; whether the agent asks at all is its own
//! configuration.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use ai_types::AIConversationId;
use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use command::r#async::Command;
use event_listener::Event;
use futures::future::BoxFuture;
use futures::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
use futures::lock::Mutex as AsyncMutex;
use futures::stream::{FuturesUnordered, TryStreamExt as _};
use futures::{FutureExt as _, future, pin_mut, select, select_biased};
use instant::Instant;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use session_sharing_protocol::common::ParticipantId;
use uuid::Uuid;
use warp_cli::agent::Harness;
use warp_core::brand::{PRODUCT_ID, PRODUCT_NAME};
use warp_core::channel::ChannelState;
use warp_multi_agent_api::response_event::{StreamFinished, StreamInit, stream_finished};
use warp_multi_agent_api::{ClientAction, ResponseEvent, response_event};
use warp_util::path::{resolve_executable, resolve_executable_in_path};
use warpui::r#async::executor::{Background, BackgroundTask};
use warpui::r#async::{Timer, block_on};
use warpui::{ModelContext, ModelSpawner, SingletonEntity as _};

use self::link::{AgentKind, AttachOutcome, Listing, SessionLink};
use self::mcp::McpCapabilities;
use self::options::{Announcements, OptionChoice, SessionOptions, observe_announcements};
use self::tool_calls::announce_complete_tool_calls;
use super::HANDSHAKE_TIMEOUT;
use super::attachments::AttachmentResolver;
use super::connection::{AcpConnection, AgentRequestHandler, Notifications, RpcError};
use super::mapping::{AcpTurnMapper, TurnEvent, command_from_raw_input};
use super::mcp_projection::KnownMcpServers;
use super::protocol::{
    self, AcpSetSettingParams, ClientCapabilities, ClientInfo, ContentBlock, FsCapabilities,
    InitializeParams, InitializeResponse, METHOD_SESSION_SET_CONFIG_OPTION, PROTOCOL_VERSION,
    PermissionOptionKind, PermissionOutcome, PromptCapabilities, RequestPermissionParams,
    RequestPermissionResponse, SessionUpdate, ToolCallContent,
};
use super::resume::{self, PhaseClock, ReopenMethod, SessionOrigin, SessionPlan};
use super::turn_driver::{
    STEER_CANCEL_DEADLINE, STEER_SETTLE_DEADLINE, TurnCancellation, TurnDriver, TurnHost,
    TurnState, TurnTelemetry, cancel_deadline,
};
use crate::ai::agent::CancellationReason;
use crate::ai::agent_sdk::driver::HarnessSetupStage;
use crate::ai::agent_sdk::driver::harness::ResolvedMCPServers;
use crate::ai::agent_sdk::setup_observability::AcpActionEvent;
use crate::ai::attachment_utils::attachments_download_dir;
use crate::ai::blocklist::{
    BlocklistAIController, ExternalHarnessCancel, ExternalHarnessPrompt, ExternalHarnessTurn,
    QueuedQueryId, ResponseStreamId,
};
use crate::server::server_api::ServerApiProvider;

#[path = "local_link.rs"]
pub(in crate::ai) mod link;
#[path = "local_mcp.rs"]
pub(in crate::ai) mod mcp;
#[path = "local_options.rs"]
pub(crate) mod options;
#[path = "local_tool_calls.rs"]
mod tool_calls;

const OPENCODE_PROGRAM: &str = "opencode";
const OPENCODE_ARGS: &[&str] = &["acp"];
const METHOD_SESSION_CLOSE: &str = "session/close";

/// ACP's error code for a session the agent refuses to open until the user signs in.
const AUTH_REQUIRED: i64 = -32000;

/// How many of the agent's last stderr lines a failed start reports.
const STDERR_TAIL_LINES: usize = 20;

/// How long a failed start waits for the killed agent's last stderr lines.
const STDERR_DRAIN_GRACE: Duration = Duration::from_secs(1);

/// How long an agent let go mid-turn has to answer the `session/cancel` that ends the turn
/// before it is killed. OpenCode answered within 40 ms in every measurement (see
/// docs/fork/opencode-acp.md).
pub(in crate::ai) const STOP_CANCEL_DEADLINE: Duration = Duration::from_secs(1);

/// How long unsolicited between-turn updates stay open without another update before settling.
pub(in crate::ai) const UNSOLICITED_UPDATE_QUIET_TIMEOUT: Duration = Duration::from_secs(2);

/// The id of the message that says what became of the conversation's earlier session.
const ATTACH_NOTICE_MESSAGE_ID: &str = "local-agent-attach-notice";

/// How long the app's exit waits, past [`STOP_CANCEL_DEADLINE`], for the agents to be killed.
const QUIT_KILL_GRACE: Duration = Duration::from_millis(200);

/// Every agent spawned that may still be running, so the app's exit can end their turns.
static AGENTS: Mutex<Vec<Weak<AgentProcess>>> = Mutex::new(Vec::new());

/// What to run as the local agent.
#[derive(Clone)]
pub(in crate::ai) struct LocalAgentLaunch {
    pub kind: AgentKind,
    pub program: String,
    pub args: Vec<String>,
    /// The session's working directory, fixed for its lifetime.
    pub cwd: PathBuf,
    /// The `PATH` the program is looked up on first and runs with, typically the user's
    /// interactive shell's. `None` keeps this process's.
    pub path_env: Option<String>,
    /// Whether a permission request the user does not allow cancels the turn instead of being
    /// answered with the reject option they chose.
    pub cancels_on_reject: bool,
}

impl LocalAgentLaunch {
    pub fn opencode(cwd: PathBuf, path_env: Option<String>) -> Self {
        Self {
            kind: AgentKind::OPENCODE,
            program: OPENCODE_PROGRAM.to_owned(),
            args: OPENCODE_ARGS.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd,
            path_env,
            // OpenCode ends the turn on a rejection but leaves its session marked busy, and its
            // background service later carries such a session on, rejected call included. Only
            // a cancelled turn is left idle.
            cancels_on_reject: true,
        }
    }
}

/// Why the local agent's session did not open.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(in crate::ai) enum LocalAgentError {
    #[error("`{program}` was not found on PATH")]
    NotInstalled { program: String },
    #[error("the agent could not be started: {0}")]
    Spawn(String),
    /// The agent started but opened no session. The text ends with its last stderr lines.
    #[error("the agent did not open a session: {0}")]
    Handshake(String),
    /// The agent refuses to open a session until the user signs in.
    #[error("the agent requires signing in")]
    AuthRequired,
}

/// Why a prompt's turn on the local agent ended without the agent's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) enum LocalAgentFailure {
    Start(LocalAgentError),
    /// The agent did not finish the turn. The text says why.
    Turn(String),
    /// The pane's shell runs on another host, where the local agent cannot work.
    RemoteSession,
    /// A slash command the local agent runs detached without streaming ACP updates back.
    UnsupportedSlashCommand {
        command: String,
    },
}

/// A `session/request_permission` from the agent, as the user is asked it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) struct PermissionPrompt {
    pub title: String,
    pub subject: PermissionSubject,
    /// Never empty.
    pub options: Vec<PermissionChoice>,
}

/// What the agent asks permission to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) enum PermissionSubject {
    Command(String),
    Edits(Vec<FileEdit>),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) struct FileEdit {
    /// Relative to the session's working directory when the file is under it, else absolute.
    pub path: String,
    /// `None` when the edit creates the file.
    pub old_text: Option<String>,
    pub new_text: String,
}

/// One answer the agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) struct PermissionChoice {
    /// Sent back to the agent when chosen.
    pub id: String,
    pub label: String,
    pub kind: PermissionChoiceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) enum PermissionChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionChoiceKind {
    fn is_reject(self) -> bool {
        match self {
            Self::RejectOnce | Self::RejectAlways => true,
            Self::AllowOnce | Self::AllowAlways => false,
        }
    }
}

/// Asks the user about the agent's permission requests.
pub(in crate::ai) trait PermissionPrompter: Send + Sync {
    /// Puts `prompt` to the user after every request asked before it. The future resolves to the
    /// chosen option id, or `None` to answer `cancelled`. It is dropped when the request is
    /// withdrawn before the user answers: the turn was cancelled, which answers it `cancelled`,
    /// or the agent went away.
    fn ask(
        &self,
        conversation_id: AIConversationId,
        prompt: PermissionPrompt,
    ) -> BoxFuture<'static, Option<String>>;
}

/// The opening of a prompt's turn, built before the agent is spawned so the prompt shows at once.
pub(in crate::ai) struct LocalAgentOpening {
    /// Carried into the session's turns, so the agent's output lands in the task the prompt was
    /// echoed into.
    mapper: AcpTurnMapper,
    /// For the caller to apply to the opening turn's stream, once. The session sends the prompt
    /// to the agent without echoing it.
    pub actions: Vec<ClientAction>,
    /// Whether the conversation had turns before this one.
    continues_conversation: bool,
}

impl LocalAgentOpening {
    /// `root_task_id` is the conversation's root task, or `None` for a new conversation, whose
    /// root task the actions create. `request_id` is the opening turn's.
    pub fn new(
        root_task_id: Option<String>,
        request_id: &str,
        user_prompt: &str,
        mcp: &ResolvedMCPServers,
    ) -> Self {
        let new_conversation = root_task_id.is_none();
        let mapper = AcpTurnMapper::new(
            root_task_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
            request_id.to_owned(),
            KnownMcpServers::from_resolved(mcp),
        );
        let actions = if new_conversation {
            mapper.initial_actions(user_prompt, None)
        } else {
            vec![mapper.user_query_action(user_prompt, None)]
        };
        Self {
            mapper,
            actions,
            continues_conversation: !new_conversation,
        }
    }
}

/// Everything a local agent session starts from.
pub(in crate::ai) struct LocalAgentStart {
    pub launch: LocalAgentLaunch,
    pub conversation_id: AIConversationId,
    pub opening: LocalAgentOpening,
    /// The session the conversation's earlier turns ran in, to continue if the agent can.
    pub link: Option<SessionLink>,
    /// The opening prompt as the agent receives it.
    pub prompt_text: String,
    /// The opening turn, already begun on the conversation.
    pub turn: ExternalHarnessTurn,
    pub follow_ups: async_channel::Receiver<ExternalHarnessPrompt>,
    pub cancels: async_channel::Receiver<ExternalHarnessCancel>,
    pub mcp: ResolvedMCPServers,
    /// The user's choices among the session's settings. Those sent before the session opens are
    /// applied before the opening prompt, later ones as they come.
    pub choices: async_channel::Receiver<OptionChoice>,
    pub permissions: Arc<dyn PermissionPrompter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) enum LocalAgentEvent {
    /// `link` ties the conversation to the session from now on.
    SessionOpened {
        link: SessionLink,
        outcome: AttachOutcome,
        /// The session's settings once the choices sent before it opened were applied, or
        /// `None` when the agent announced none.
        options: Option<SessionOptions>,
    },
    /// The agent announced its session's settings anew.
    Options(SessionOptions),
    /// The agent applied or turned down a choice.
    ChoiceSettled {
        choice: OptionChoice,
        outcome: ChoiceOutcome,
    },
    /// The session's link as the agent listed it after the conversation's turn numbered
    /// `after_turn`, the latest one noted then, had ended.
    Linked { link: SessionLink, after_turn: u64 },
    /// The session never opened. Nothing follows.
    Failed(LocalAgentError),
    /// The turn driver stopped: the agent exited, or the follow-up sink closed between turns.
    Stopped,
}

/// What came of a choice among the session's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) enum ChoiceOutcome {
    Applied,
    /// The session, as the agent last announced it, does not offer the chosen value.
    NotOffered,
    /// The agent refused it. The text says why.
    Refused(String),
}

/// A running local agent. Dropping it cancels the turn the agent is running, if any, closes any
/// tracked background child sessions, and kills the agent once they settle or
/// [`STOP_CANCEL_DEADLINE`] has passed, without waiting for either.
pub(in crate::ai) struct LocalAgentSession {
    pub events: async_channel::Receiver<LocalAgentEvent>,
    /// `None` when the agent could not be spawned.
    process: Option<Arc<AgentProcess>>,
    turns_ended: async_channel::Sender<u64>,
}

impl LocalAgentSession {
    /// The agent's process id, or `None` when it could not be spawned.
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(|process| process.pid)
    }

    /// Tells the session that the turn of its conversation numbered `turn` ended, so that it
    /// reports the session's link once the agent's record of the session reflects the turn.
    pub fn note_turn_ended(&self, turn: u64) {
        let _ = self.turns_ended.try_send(turn);
    }

    /// Stops the session's agent the way the app's exit stops every agent.
    #[cfg(test)]
    pub(in crate::ai) fn stop_before_quit(&self) {
        stop_agents_before_quit(self.process.iter().cloned().collect());
    }
}

impl Drop for LocalAgentSession {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            process.release();
        }
    }
}

/// Lets every local agent go as if its session were dropped, and waits until each has been
/// killed, about [`STOP_CANCEL_DEADLINE`] at most, so no agent is left mid-turn when the app
/// exits. Blocks the calling thread.
pub(crate) fn stop_local_agents_before_quit() {
    stop_agents_before_quit(
        AGENTS
            .lock()
            .drain(..)
            .filter_map(|agent| agent.upgrade())
            .collect(),
    );
}

/// [`stop_local_agents_before_quit`] for `agents` alone.
fn stop_agents_before_quit(agents: Vec<Arc<AgentProcess>>) {
    if agents.is_empty() {
        return;
    }
    for agent in &agents {
        agent.release();
    }
    block_on(async {
        let killed = future::join_all(agents.iter().map(|agent| agent.alive.recv())).fuse();
        let deadline = Timer::after(STOP_CANCEL_DEADLINE + QUIT_KILL_GRACE).fuse();
        pin_mut!(killed, deadline);
        select! {
            _ = killed => {}
            _ = deadline => log::warn!("Quitting before every local agent was stopped"),
        }
    });
}

/// Spawns the agent, opens its session, and runs `start.turn` and every later prompt through it.
pub(in crate::ai) fn start_local_agent(
    start: LocalAgentStart,
    ctx: &mut ModelContext<BlocklistAIController>,
) -> LocalAgentSession {
    let server_api = ServerApiProvider::as_ref(ctx);
    // With no task to download from, the resolver never uses these clients.
    let attachments = AttachmentResolver::new(
        server_api.get_ai_client(),
        server_api.get_http_client(),
        None,
        attachments_download_dir(&start.launch.cwd),
    );
    let controller = ctx.spawner();
    let conversation_id = start.conversation_id;
    run_session(
        start,
        attachments,
        &ctx.background_executor(),
        move |process, turn_state| {
            Arc::new(LocalTurnHost {
                controller,
                conversation_id,
                process,
                turn_state,
            })
        },
    )
}

/// [`start_local_agent`] apart from the app: `host` builds the turn host for the spawned agent
/// and the session's turn activity.
fn run_session(
    start: LocalAgentStart,
    attachments: AttachmentResolver,
    executor: &Arc<Background>,
    host: impl FnOnce(Arc<AgentProcess>, Arc<TurnState>) -> Arc<dyn TurnHost>,
) -> LocalAgentSession {
    let (events_tx, events) = async_channel::unbounded();
    let (turns_ended, turn_ends) = async_channel::unbounded();
    let (interrupts, driver_cancels) = async_channel::unbounded();
    let turn_state = Arc::<TurnState>::default();
    let child_sessions = Arc::<ChildSessions>::default();
    let turn_control = TurnControl {
        state: turn_state.clone(),
        interrupts: interrupts.clone(),
        child_sessions: child_sessions.clone(),
    };
    let agent = match spawn_agent(&start.launch, turn_control, executor) {
        Ok(agent) => agent,
        Err(error) => {
            let _ = events_tx.try_send(LocalAgentEvent::Failed(error));
            return LocalAgentSession {
                events,
                process: None,
                turns_ended,
            };
        }
    };
    let process = agent.process.clone();
    let host = host(process.clone(), turn_state.clone());
    let LocalAgentStart {
        launch,
        conversation_id,
        opening,
        link,
        prompt_text,
        turn,
        follow_ups,
        cancels,
        mcp,
        choices,
        permissions,
    } = start;
    executor
        .spawn(forward_interrupts(cancels, interrupts.clone()))
        .detach();
    let handler = permission_handler(
        conversation_id,
        permissions,
        launch.cwd.clone(),
        launch.cancels_on_reject,
        interrupts,
    );
    let task_executor = executor.clone();
    executor
        .spawn(async move {
            let opened = match open_session(
                agent,
                &launch,
                link,
                &mcp,
                &choices,
                handler,
                &task_executor,
            )
            .await
            {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = events_tx.send(LocalAgentEvent::Failed(error)).await;
                    return;
                }
            };
            if opened.closes_sessions {
                child_sessions.attach(opened.connection.clone(), opened.session_id.clone());
            }
            // The opening reports the settings the agent announced while the session opened.
            while opened.announcements.received.try_recv().is_ok() {}
            let options = opened.announcements.latest.lock().clone();
            let _ = events_tx
                .send(LocalAgentEvent::SessionOpened {
                    link: opened.link.clone(),
                    outcome: opened.outcome,
                    options: options.clone(),
                })
                .await;
            for (choice, outcome) in &opened.settled {
                let _ = events_tx
                    .send(LocalAgentEvent::ChoiceSettled {
                        choice: choice.clone(),
                        outcome: outcome.clone(),
                    })
                    .await;
            }
            // All stop with the session.
            let _forwarding = task_executor.spawn(forward_announcements(
                opened.announcements.received.clone(),
                options.clone(),
                events_tx.clone(),
            ));
            let _choosing = task_executor.spawn(apply_later_choices(
                opened.connection.clone(),
                opened.session_id.clone(),
                opened.announcements.latest.clone(),
                choices,
                events_tx.clone(),
            ));
            let (driver_follow_ups, follow_ups_for_driver) = async_channel::unbounded();
            let _follow_ups = task_executor.spawn(forward_follow_ups(
                follow_ups,
                driver_follow_ups,
                turn_state.clone(),
                child_sessions,
            ));
            if opened.lists_sessions {
                task_executor
                    .spawn(report_link_after_turns(
                        opened.connection.clone(),
                        opened.link,
                        turn_ends,
                        events_tx.clone(),
                    ))
                    .detach();
            }
            attachments.set_prompt_capabilities(opened.prompt_capabilities);
            let LocalAgentOpening {
                mut mapper,
                continues_conversation,
                ..
            } = opening;
            if let Some(notice) = opening_notice(
                link::attach_notice(opened.outcome, continues_conversation),
                &opened.settled,
                options.as_ref(),
            ) {
                let notice = SessionUpdate::AgentMessageChunk {
                    content: ContentBlock::Text { text: notice },
                    message_id: Some(ATTACH_NOTICE_MESSAGE_ID.to_owned()),
                    meta: Value::Null,
                };
                for event in mapper.map_update(notice) {
                    if let TurnEvent::Actions(actions) = event {
                        let _ = host.apply_actions(&turn.stream_id, actions).await;
                    }
                }
                // The agent's own first message starts after the notice, whatever its id.
                mapper.start_segment(turn.request_id.clone());
            }
            let driver = TurnDriver {
                connection: opened.connection,
                notifications: opened.notifications,
                follow_ups: Some(follow_ups_for_driver),
                cancels: Some(driver_cancels),
                host,
                telemetry: Arc::new(NoTelemetry),
                state: turn_state,
                harness: Harness::OpenCode,
                turn,
                session_id: opened.session_id,
                suppressed_startup_message: None,
                prompt_text,
                initial_inbox_ready: None,
                skip_initial_prompt: false,
                initial_attachments: Vec::new(),
                attachments: Arc::new(attachments),
                boundary_snapshot: Arc::default(),
                // The host captures no snapshots, so nothing is ever saved.
                save_requests: async_channel::bounded(1).0,
                queued: VecDeque::new(),
                cancel_deadline: STEER_CANCEL_DEADLINE,
                steer_settle_deadline: STEER_SETTLE_DEADLINE,
                timer_factory: Arc::new(cancel_deadline),
                steering_supported: opened.steering_supported,
                steering: None,
                awaiting_steer: VecDeque::new(),
                late_steers: Mutex::new(FuturesUnordered::new()),
            };
            driver.run(&mut mapper).await;
            let _ = events_tx.send(LocalAgentEvent::Stopped).await;
        })
        .detach();
    LocalAgentSession {
        events,
        process: Some(process),
        turns_ended,
    }
}

/// Reports `link` again, with the session's latest update as the agent lists it, after each
/// end of a turn noted on `turn_ends`, whether or not the update changed.
async fn report_link_after_turns(
    connection: Arc<AcpConnection>,
    mut link: SessionLink,
    turn_ends: async_channel::Receiver<u64>,
    events: async_channel::Sender<LocalAgentEvent>,
) {
    while let Ok(mut after_turn) = turn_ends.recv().await {
        while let Ok(later) = turn_ends.try_recv() {
            after_turn = later;
        }
        let Listing::Listed {
            updated_at: Some(updated_at),
        } = link::list_session(&connection, &link.session_id, &link.cwd).await
        else {
            continue;
        };
        link.updated_at = Some(updated_at);
        if events
            .send(LocalAgentEvent::Linked {
                link: link.clone(),
                after_turn,
            })
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Reports each announcement of the session's settings that differs from the one before it,
/// starting from `last`.
async fn forward_announcements(
    received: async_channel::Receiver<SessionOptions>,
    mut last: Option<SessionOptions>,
    events: async_channel::Sender<LocalAgentEvent>,
) {
    while let Ok(options) = received.recv().await {
        if last.as_ref() == Some(&options) {
            continue;
        }
        last = Some(options.clone());
        if events
            .send(LocalAgentEvent::Options(options))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Applies each choice as it comes, and reports what came of it.
async fn apply_later_choices(
    connection: Arc<AcpConnection>,
    session_id: String,
    latest: Arc<Mutex<Option<SessionOptions>>>,
    choices: async_channel::Receiver<OptionChoice>,
    events: async_channel::Sender<LocalAgentEvent>,
) {
    while let Ok(choice) = choices.recv().await {
        let outcome = apply_choice(&connection, &session_id, &latest, &choice).await;
        if events
            .send(LocalAgentEvent::ChoiceSettled { choice, outcome })
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Asks the agent to apply `choice` to its session, when the session offers the chosen value as
/// the agent last announced it.
async fn apply_choice(
    connection: &AcpConnection,
    session_id: &str,
    latest: &Mutex<Option<SessionOptions>>,
    choice: &OptionChoice,
) -> ChoiceOutcome {
    let config_id = latest
        .lock()
        .as_ref()
        .and_then(|options| options.offering(choice))
        .map(|option| option.id.clone());
    let Some(config_id) = config_id else {
        return ChoiceOutcome::NotOffered;
    };
    let params = AcpSetSettingParams {
        session_id: session_id.to_owned(),
        config_id,
        value: choice.value.value.clone(),
    };
    match connection
        .request::<_, serde_json::Value>(METHOD_SESSION_SET_CONFIG_OPTION, params)
        .await
    {
        Ok(_) => ChoiceOutcome::Applied,
        Err(error) => ChoiceOutcome::Refused(format!("{error:#}")),
    }
}

/// The note shown with the opening prompt: `attach`, what became of the conversation's earlier
/// session, then a line for each choice the session did not take. `options` are the session's
/// settings.
fn opening_notice(
    attach: Option<String>,
    settled: &[(OptionChoice, ChoiceOutcome)],
    options: Option<&SessionOptions>,
) -> Option<String> {
    let untaken = settled.iter().filter_map(|(choice, outcome)| match outcome {
        ChoiceOutcome::Applied => None,
        ChoiceOutcome::NotOffered | ChoiceOutcome::Refused(_) => {
            let chosen = &choice.value.name;
            Some(match options.and_then(|options| options.get(&choice.category)) {
                Some(option) => format!(
                    "Note from {PRODUCT_NAME}: the agent's session did not take \"{chosen}\", so \
                     it uses \"{}\".",
                    option.current_value().name
                ),
                None => format!(
                    "Note from {PRODUCT_NAME}: the agent's session did not take \"{chosen}\"."
                ),
            })
        }
    });
    let notes: Vec<String> = attach.into_iter().chain(untaken).collect();
    (!notes.is_empty()).then(|| notes.join("\n\n"))
}

/// Handle on the agent's child process. A supervisor task owns the child until it exits, so its
/// pid, and with it the process group a kill targets, cannot be reused while a handle can kill.
struct AgentProcess {
    pid: u32,
    /// Asks the supervisor to end the agent; dropping every handle ends it at once.
    endings: async_channel::Sender<Ending>,
    /// Set once the session's owner has dropped it, after which the session leaves the
    /// conversation alone: the owner has settled its turn, and the controller's sinks may belong
    /// to a later session.
    released: AtomicBool,
    /// Notified once `released` is set.
    on_release: Event,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// Closed once the supervisor has seen the agent exit or has killed it.
    alive: async_channel::Receiver<()>,
}

/// How the supervisor ends the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Now,
    /// Once the turn the agent is running, if any, has been cancelled and any tracked background
    /// child sessions have been closed, or after [`STOP_CANCEL_DEADLINE`]. Killed mid-turn or
    /// with running child sessions, OpenCode leaves those sessions to be carried on later by its
    /// background service, without the user.
    AfterTurn,
}

/// Ends the turn and background child sessions the agent is running before teardown.
struct TurnControl {
    state: Arc<TurnState>,
    /// Handled like the user's interrupts: `session/cancel`, then every permission request still
    /// waiting answered `cancelled`.
    interrupts: async_channel::Sender<ExternalHarnessCancel>,
    child_sessions: Arc<ChildSessions>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CloseSessionParams<'a> {
    session_id: &'a str,
}

/// Tracks background child sessions reported on the agent's stdout so they can be settled with
/// `session/close` before the agent is closed or killed.
#[derive(Default)]
struct ChildSessions {
    /// Child session ids in discovery order, deduplicated.
    ids: Mutex<Vec<String>>,
    /// Set once the session opens on an agent advertising `sessionCapabilities.close`.
    target: Mutex<Option<CloseTarget>>,
    /// Serializes settling across the supervisor and the follow-up forwarder so it runs once and
    /// concurrent callers wait for it before closing stdin or killing the agent.
    settled: AsyncMutex<bool>,
}

struct CloseTarget {
    connection: Arc<AcpConnection>,
    parent_session_id: String,
}

impl ChildSessions {
    fn record(&self, child_id: &str) {
        if child_id.is_empty() {
            return;
        }
        let mut ids = self.ids.lock();
        if !ids.iter().any(|known| known == child_id) {
            ids.push(child_id.to_owned());
        }
    }

    fn attach(&self, connection: Arc<AcpConnection>, parent_session_id: String) {
        *self.target.lock() = Some(CloseTarget {
            connection,
            parent_session_id,
        });
    }

    /// Closes every tracked child session (newest first) and then the parent session, within
    /// `deadline`. Idempotent: a concurrent caller waits until the first finishes.
    async fn settle(&self, deadline: Duration) {
        let mut settled = self.settled.lock().await;
        if *settled {
            return;
        }
        let children = self.ids.lock().clone();
        let target = self
            .target
            .lock()
            .as_ref()
            .map(|target| (target.connection.clone(), target.parent_session_id.clone()));
        let Some((connection, parent_session_id)) = target else {
            return;
        };
        let child_ids: Vec<String> = children
            .into_iter()
            .rev()
            .filter(|id| id != &parent_session_id)
            .collect();
        if child_ids.is_empty() {
            return;
        }
        *settled = true;
        let close_all = async {
            // Close children before the parent so no child finishes mid-teardown and triggers a
            // detached continuation round on the parent after it was closed.
            future::join_all(child_ids.iter().map(|id| close_session(&connection, id))).await;
            close_session(&connection, &parent_session_id).await;
        }
        .fuse();
        let timeout = Timer::after(deadline).fuse();
        pin_mut!(close_all, timeout);
        select! {
            _ = close_all => {}
            _ = timeout => log::warn!(
                "The local agent did not close its child sessions within {deadline:?}"
            ),
        }
    }
}

async fn close_session(connection: &AcpConnection, session_id: &str) {
    if let Err(error) = connection
        .request::<_, Value>(METHOD_SESSION_CLOSE, CloseSessionParams { session_id })
        .await
    {
        log::debug!("Closing local agent session {session_id} failed: {error:#}");
    }
}

/// Child session ids announced in a `session/update` notification, from OpenCode's
/// `_meta."opencode/child-session"` tag or a tool call's `rawOutput.metadata.sessionID`.
fn child_session_ids_in(message: &Value) -> Vec<&str> {
    if message.get("method").and_then(Value::as_str) != Some(protocol::METHOD_SESSION_UPDATE) {
        return Vec::new();
    }
    let parent = message.pointer("/params/sessionId").and_then(Value::as_str);
    let candidates = [
        message
            .pointer("/params/update/_meta/opencode~1child-session/id")
            .and_then(Value::as_str),
        message
            .pointer("/params/_meta/opencode~1child-session/id")
            .and_then(Value::as_str),
        message
            .pointer("/params/update/rawOutput/metadata/sessionID")
            .and_then(Value::as_str),
    ];
    let mut ids = Vec::new();
    for id in candidates.into_iter().flatten() {
        if !id.is_empty() && Some(id) != parent && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// `agent_stdout` unchanged, with every child session id it announces recorded in `child_sessions`
/// before the message that announces it is delivered.
fn observe_child_sessions(
    agent_stdout: impl AsyncRead + Send + Unpin + 'static,
    child_sessions: Arc<ChildSessions>,
) -> impl AsyncRead + Send + Unpin + 'static {
    BufReader::new(agent_stdout)
        .lines()
        .map_ok(move |line| {
            if (line.contains("child-session") || line.contains("sessionID"))
                && let Ok(message) = serde_json::from_str::<Value>(&line)
            {
                for child_id in child_session_ids_in(&message) {
                    child_sessions.record(child_id);
                }
            }
            let mut bytes = line.into_bytes();
            bytes.push(b'\n');
            bytes
        })
        .into_async_read()
}

impl AgentProcess {
    /// Kills the agent and its process group, unless it has already exited.
    fn kill(&self) {
        let _ = self.endings.try_send(Ending::Now);
    }

    fn release(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            self.on_release.notify(usize::MAX);
            let _ = self.endings.try_send(Ending::AfterTurn);
        }
    }

    fn is_released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }

    async fn wait_until_released(&self) {
        loop {
            if self.is_released() {
                return;
            }
            let listener = self.on_release.listen();
            if self.is_released() {
                return;
            }
            listener.await;
        }
    }

    fn stderr_tail(&self) -> String {
        Vec::from(self.stderr_tail.lock().clone()).join("\n")
    }
}

/// A spawned agent whose stdio the session has yet to connect to.
struct SpawnedAgent {
    process: Arc<AgentProcess>,
    stdin: Box<dyn AsyncWrite + Send + Unpin>,
    stdout: Box<dyn AsyncRead + Send + Unpin>,
    /// Collects the agent's stderr into its tail; finishes when the agent closes it.
    stderr: BackgroundTask,
}

fn spawn_agent(
    launch: &LocalAgentLaunch,
    turn: TurnControl,
    executor: &Background,
) -> Result<SpawnedAgent, LocalAgentError> {
    let program = match &launch.path_env {
        Some(path_env) => resolve_executable_in_path(&launch.program, OsStr::new(path_env))
            .or_else(|| resolve_executable(&launch.program)),
        None => resolve_executable(&launch.program),
    }
    .ok_or_else(|| LocalAgentError::NotInstalled {
        program: launch.program.clone(),
    })?
    .into_owned();
    // A session of its own keeps the agent off this process's controlling terminal and makes it
    // the leader of a process group that can be killed as a whole.
    #[cfg(unix)]
    let mut command = Command::new_with_session(&program);
    #[cfg(not(unix))]
    let mut command = Command::new(&program);
    command
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path_env) = &launch.path_env {
        command.env("PATH", path_env);
    }
    let mut child = command
        .spawn()
        .map_err(|error| LocalAgentError::Spawn(format!("{}: {error}", program.display())))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(LocalAgentError::Spawn(
            "the agent's stdio was not piped".to_owned(),
        ));
    };
    let pid = child.id();
    let stdout = observe_child_sessions(stdout, turn.child_sessions.clone());
    let (endings, ending_requests) = async_channel::bounded(1);
    let (alive_while_supervised, alive) = async_channel::bounded::<()>(1);
    executor
        .spawn(async move {
            let _alive = alive_while_supervised;
            let kill = async {
                let exited = child.status().fuse();
                pin_mut!(exited);
                let ending = select! {
                    status = exited => {
                        log::info!("The local agent exited: {status:?}");
                        return false;
                    }
                    ending = ending_requests.recv().fuse() => ending.unwrap_or(Ending::Now),
                };
                if ending == Ending::AfterTurn {
                    let deadline = Instant::now() + STOP_CANCEL_DEADLINE;
                    if turn.state.is_in_turn() {
                        let _ = turn.interrupts.try_send(ExternalHarnessCancel);
                        select! {
                            status = exited => {
                                log::info!("The local agent exited: {status:?}");
                                return false;
                            }
                            _ = turn.state.wait_until_idle().fuse() => {}
                            _ = Timer::after(STOP_CANCEL_DEADLINE).fuse() => log::warn!(
                                "The local agent did not end its turn within \
                                 {STOP_CANCEL_DEADLINE:?} of session/cancel"
                            ),
                        }
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !remaining.is_zero() {
                        select! {
                            status = exited => {
                                log::info!("The local agent exited: {status:?}");
                                return false;
                            }
                            _ = turn.child_sessions.settle(remaining).fuse() => {}
                            _ = Timer::after(remaining).fuse() => log::warn!(
                                "The local agent did not close its child sessions within \
                                 {STOP_CANCEL_DEADLINE:?}"
                            ),
                        }
                    }
                }
                true
            }
            .await;
            if kill {
                #[cfg(unix)]
                kill_process_group(pid);
                let _ = child.kill();
                let _ = child.status().await;
            }
        })
        .detach();
    let stderr_tail = Arc::<Mutex<VecDeque<String>>>::default();
    let stderr = executor.spawn(collect_stderr(stderr, stderr_tail.clone()));
    let process = Arc::new(AgentProcess {
        pid,
        endings,
        released: AtomicBool::new(false),
        on_release: Event::new(),
        stderr_tail,
        alive,
    });
    let mut agents = AGENTS.lock();
    agents.retain(|agent| agent.strong_count() > 0);
    agents.push(Arc::downgrade(&process));
    drop(agents);
    Ok(SpawnedAgent {
        process,
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr,
    })
}

/// Passes the user's interrupts on to the turn driver, which takes the session's own as well.
async fn forward_interrupts(
    from: async_channel::Receiver<ExternalHarnessCancel>,
    to: async_channel::Sender<ExternalHarnessCancel>,
) {
    while let Ok(interrupt) = from.recv().await {
        if to.send(interrupt).await.is_err() {
            return;
        }
    }
}

/// Passes follow-ups on to the turn driver, holding its channel open on close until any active
/// turn ends and tracked child sessions are closed so `TurnDriver` does not close the agent's
/// stdin before `session/close` goes out.
async fn forward_follow_ups(
    from: async_channel::Receiver<ExternalHarnessPrompt>,
    to: async_channel::Sender<ExternalHarnessPrompt>,
    turn_state: Arc<TurnState>,
    child_sessions: Arc<ChildSessions>,
) {
    while let Ok(prompt) = from.recv().await {
        if to.send(prompt).await.is_err() {
            return;
        }
    }
    turn_state.wait_until_idle().await;
    child_sessions.settle(STOP_CANCEL_DEADLINE).await;
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    if let Ok(pid) = i32::try_from(pid) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// Keeps the last [`STDERR_TAIL_LINES`] lines the agent writes to stderr. Reads until the agent
/// closes it, so a chatty agent never blocks on a full pipe.
async fn collect_stderr(stderr: impl AsyncRead + Unpin, tail: Arc<Mutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let mut tail = tail.lock();
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
        }
    }
}

/// A session the agent opened.
struct OpenedSession {
    connection: Arc<AcpConnection>,
    notifications: Notifications,
    session_id: String,
    link: SessionLink,
    outcome: AttachOutcome,
    /// Whether the agent lists its sessions through `session/list`.
    lists_sessions: bool,
    /// Whether the agent accepts `session/close`.
    closes_sessions: bool,
    steering_supported: bool,
    prompt_capabilities: PromptCapabilities,
    announcements: Announcements,
    /// The choices sent before the session opened, and what came of each.
    settled: Vec<(OptionChoice, ChoiceOutcome)>,
}

/// Connects to the spawned agent and opens its session within [`HANDSHAKE_TIMEOUT`] per phase.
/// On failure the agent is killed.
async fn open_session(
    agent: SpawnedAgent,
    launch: &LocalAgentLaunch,
    link: Option<SessionLink>,
    mcp: &ResolvedMCPServers,
    choices: &async_channel::Receiver<OptionChoice>,
    handler: AgentRequestHandler,
    executor: &Arc<Background>,
) -> Result<OpenedSession, LocalAgentError> {
    let SpawnedAgent {
        process,
        stdin,
        stdout,
        stderr,
    } = agent;
    let (stdout, announcements) = observe_announcements(stdout);
    let (connection, notifications) = AcpConnection::new(
        announce_complete_tool_calls(stdout),
        stdin,
        handler,
        executor,
    );
    let clock = PhaseClock::start(HarnessSetupStage::Initialize, "initializing");
    let handshake = handshake(
        connection,
        notifications,
        &clock,
        launch,
        link,
        mcp,
        announcements,
        choices,
    )
    .fuse();
    let deadline = clock.expire(HANDSHAKE_TIMEOUT).fuse();
    pin_mut!(handshake, deadline);
    let error = select! {
        opened = handshake => match opened {
            Ok(opened) => {
                stderr.detach();
                return Ok(opened);
            }
            Err(error) => error,
        },
        _ = deadline => anyhow!(
            "the agent did not finish {} within {HANDSHAKE_TIMEOUT:?}",
            clock.phase()
        ),
    };
    process.kill();
    if error
        .downcast_ref::<RpcError>()
        .is_some_and(|error| error.code == AUTH_REQUIRED)
    {
        return Err(LocalAgentError::AuthRequired);
    }
    select! {
        _ = stderr.fuse() => {}
        _ = Timer::after(STDERR_DRAIN_GRACE).fuse() => {}
    }
    let tail = process.stderr_tail();
    Err(LocalAgentError::Handshake(if tail.is_empty() {
        format!("{error:#}")
    } else {
        format!("{error:#}\n{tail}")
    }))
}

/// Opens the agent's session: `link`'s when the agent can reopen it, else a new one, handed the
/// servers of `mcp` the agent takes, with the choices sent so far applied.
#[allow(clippy::too_many_arguments)]
async fn handshake(
    connection: AcpConnection,
    notifications: Notifications,
    clock: &PhaseClock,
    launch: &LocalAgentLaunch,
    link: Option<SessionLink>,
    mcp: &ResolvedMCPServers,
    announcements: Announcements,
    choices: &async_channel::Receiver<OptionChoice>,
) -> Result<OpenedSession> {
    let initialize: serde_json::Value = connection
        .request(
            protocol::METHOD_INITIALIZE,
            InitializeParams {
                protocol_version: PROTOCOL_VERSION,
                client_capabilities: ClientCapabilities {
                    fs: FsCapabilities {
                        read_text_file: false,
                        write_text_file: false,
                    },
                    terminal: false,
                },
                client_info: ClientInfo {
                    name: PRODUCT_ID.to_owned(),
                    title: PRODUCT_NAME.to_owned(),
                    version: ChannelState::app_version()
                        .unwrap_or(env!("CARGO_PKG_VERSION"))
                        .to_owned(),
                },
            },
        )
        .await
        .context("initialize failed")?;
    // `InitializeResponse` leaves out `session/list` and `session/close`, which only the local
    // agent uses.
    let lists_sessions = initialize
        .pointer("/agentCapabilities/sessionCapabilities/list")
        .is_some_and(|list| !list.is_null());
    let closes_sessions = initialize
        .pointer("/agentCapabilities/sessionCapabilities/close")
        .is_some_and(|close| !close.is_null());
    let initialize: InitializeResponse =
        serde_json::from_value(initialize).context("initialize failed")?;
    if initialize.protocol_version != PROTOCOL_VERSION {
        bail!(
            "the agent speaks ACP protocol v{} but this client requires v{PROTOCOL_VERSION}",
            initialize.protocol_version
        );
    }
    let mcp_servers = mcp::servers_for_agent(
        mcp,
        McpCapabilities::announced(initialize.agent_capabilities.extra.get("mcpCapabilities")),
    );
    clock.restart(HarnessSetupStage::SessionOpen, "opening its session");
    let reopen_method = ReopenMethod::for_agent(&initialize.agent_capabilities);
    let reopening = link::session_to_reopen(
        link.as_ref(),
        &launch.kind,
        &launch.cwd,
        reopen_method.is_some(),
    );
    let (plan, listing) = match (&reopening, reopen_method) {
        (Ok(link), Some(method)) => {
            let listing = if lists_sessions {
                link::list_session(&connection, &link.session_id, &link.cwd).await
            } else {
                Listing::Unavailable
            };
            let session_id = link.session_id.clone();
            (SessionPlan::Reopen { method, session_id }, listing)
        }
        (Ok(_), None) | (Err(_), _) => (SessionPlan::New, Listing::Unavailable),
    };
    let (session, origin) = resume::open_session(
        &connection,
        plan,
        launch.cwd.display().to_string(),
        mcp_servers,
        None,
        clock,
    )
    .await?;
    if let SessionOrigin::ResumeMissed(miss) = &origin {
        log::warn!("Could not resume the local agent's session ({miss}); continuing in a new one");
    }
    let outcome = match reopening {
        Ok(link) => {
            link::reopen_outcome(link, &listing, matches!(origin, SessionOrigin::Resumed(_)))
        }
        Err(reason) => AttachOutcome::Fresh(reason),
    };
    let updated_at = match (outcome, listing) {
        (AttachOutcome::Resumed(_), Listing::Listed { updated_at }) => updated_at,
        (AttachOutcome::Resumed(_), Listing::Absent | Listing::Unavailable)
        | (AttachOutcome::Fresh(_), _) => None,
    };
    clock.restart(
        HarnessSetupStage::ModelConfig,
        "applying the chosen settings",
    );
    let mut settled = Vec::new();
    while let Ok(choice) = choices.try_recv() {
        let outcome = apply_choice(
            &connection,
            &session.session_id,
            &announcements.latest,
            &choice,
        )
        .await;
        settled.push((choice, outcome));
    }
    Ok(OpenedSession {
        connection: Arc::new(connection),
        notifications,
        link: SessionLink {
            agent: launch.kind.clone(),
            session_id: session.session_id.clone(),
            cwd: launch.cwd.clone(),
            updated_at,
            turn_open: false,
        },
        session_id: session.session_id,
        outcome,
        lists_sessions,
        closes_sessions,
        steering_supported: initialize.supports_steering(),
        prompt_capabilities: initialize.agent_capabilities.prompt_capabilities,
        announcements,
        settled,
    })
}

/// Answers the agent's requests: permission requests go to the user, and nothing else is
/// offered. `cwd` is the session's working directory. With `cancels_on_reject`, a request the
/// user does not allow cancels the turn through `interrupts`.
fn permission_handler(
    conversation_id: AIConversationId,
    permissions: Arc<dyn PermissionPrompter>,
    cwd: PathBuf,
    cancels_on_reject: bool,
    interrupts: async_channel::Sender<ExternalHarnessCancel>,
) -> AgentRequestHandler {
    Arc::new(move |method, params| match method {
        protocol::METHOD_REQUEST_PERMISSION => {
            // Asked here rather than in the returned future, which runs on a task of its own, so
            // the user is asked in the order the agent sent its requests.
            let params: RequestPermissionParams = match serde_json::from_value(params) {
                Ok(params) => params,
                Err(error) => return future::ready(Err(RpcError::internal(error))).boxed(),
            };
            let (chosen, options) = match permission_prompt(params, &cwd) {
                Some(prompt) => {
                    let options = prompt.options.clone();
                    (permissions.ask(conversation_id, prompt), options)
                }
                None => {
                    log::warn!(
                        "The local agent asked for permission without an option to answer with"
                    );
                    (future::ready(None).boxed(), Vec::new())
                }
            };
            let interrupts = interrupts.clone();
            async move {
                let outcome = match permission_reply(chosen.await, &options, cancels_on_reject) {
                    PermissionReply::Selected(option_id) => {
                        PermissionOutcome::Selected { option_id }
                    }
                    PermissionReply::Cancelled => PermissionOutcome::Cancelled,
                    PermissionReply::CancelTurn => {
                        // The turn driver sends `session/cancel` and only then answers this
                        // request `cancelled`, in this handler's place.
                        let _ = interrupts.send(ExternalHarnessCancel).await;
                        return future::pending().await;
                    }
                };
                serde_json::to_value(RequestPermissionResponse { outcome })
                    .map_err(RpcError::internal)
            }
            .boxed()
        }
        other => future::ready(Err(RpcError::method_not_found(other))).boxed(),
    })
}

/// How a permission request is answered once the user has decided.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PermissionReply {
    Selected(String),
    Cancelled,
    /// The request is not answered on its own: the whole turn is cancelled.
    CancelTurn,
}

/// The reply to the user's decision `chosen` (an option id, or `None` for no choice) among
/// `options`.
fn permission_reply(
    chosen: Option<String>,
    options: &[PermissionChoice],
    cancels_on_reject: bool,
) -> PermissionReply {
    let is_reject = |id: &str| {
        options
            .iter()
            .any(|option| option.id == id && option.kind.is_reject())
    };
    match (chosen, cancels_on_reject) {
        (Some(option_id), false) => PermissionReply::Selected(option_id),
        (None, false) => PermissionReply::Cancelled,
        (Some(option_id), true) if !is_reject(&option_id) => PermissionReply::Selected(option_id),
        (Some(_) | None, true) => PermissionReply::CancelTurn,
    }
}

/// The prompt for a permission request in a session working in `cwd`, or `None` when it offers
/// no option of a known kind.
fn permission_prompt(params: RequestPermissionParams, cwd: &Path) -> Option<PermissionPrompt> {
    let options: Vec<PermissionChoice> = params
        .options
        .into_iter()
        .filter_map(|option| {
            let kind = match option.kind {
                PermissionOptionKind::AllowOnce => PermissionChoiceKind::AllowOnce,
                PermissionOptionKind::AllowAlways => PermissionChoiceKind::AllowAlways,
                PermissionOptionKind::RejectOnce => PermissionChoiceKind::RejectOnce,
                PermissionOptionKind::RejectAlways => PermissionChoiceKind::RejectAlways,
                PermissionOptionKind::Unknown => return None,
            };
            Some(PermissionChoice {
                id: option.option_id,
                label: option.name,
                kind,
            })
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let call = params.tool_call;
    let edits: Vec<FileEdit> = call
        .content
        .into_iter()
        .flatten()
        .filter_map(|content| match content {
            ToolCallContent::Diff {
                path,
                old_text,
                new_text,
            } => Some(FileEdit {
                path: path_under(&path, cwd).unwrap_or(path),
                old_text,
                new_text,
            }),
            ToolCallContent::Content { .. }
            | ToolCallContent::Terminal { .. }
            | ToolCallContent::Unsupported => None,
        })
        .collect();
    let subject = if !edits.is_empty() {
        PermissionSubject::Edits(edits)
    } else if let Some(command) = command_from_raw_input(call.raw_input.as_ref(), call.kind, "") {
        PermissionSubject::Command(command)
    } else {
        PermissionSubject::Other
    };
    Some(PermissionPrompt {
        title: call.title.or(call.name).unwrap_or_default(),
        subject,
        options,
    })
}

/// `path` relative to `dir`, when it lies inside it.
fn path_under(path: &str, dir: &Path) -> Option<String> {
    let relative = Path::new(path).strip_prefix(dir).ok()?;
    (!relative.as_os_str().is_empty()).then(|| relative.display().to_string())
}

/// The turn driver's view of the terminal's AI controller, reached on the foreground thread.
/// Once the session is released it changes nothing, yet lets the turn running then drain to the
/// agent's answer: only an answered turn leaves the agent's session idle.
struct LocalTurnHost {
    controller: ModelSpawner<BlocklistAIController>,
    conversation_id: AIConversationId,
    process: Arc<AgentProcess>,
    turn_state: Arc<TurnState>,
}

impl LocalTurnHost {
    /// Runs `f` on the controller. `None` once the session's owner has released it or the
    /// controller is gone.
    async fn update<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut BlocklistAIController, &mut ModelContext<BlocklistAIController>) -> T
        + Send
        + 'static,
    ) -> Option<T> {
        if self.process.is_released() {
            return None;
        }
        let process = self.process.clone();
        let applied = self
            .controller
            .spawn(move |controller, ctx| (!process.is_released()).then(|| f(controller, ctx)))
            .fuse();
        // Not left waiting on the foreground thread once released: the app's exit blocks it until
        // the turn has ended.
        let released = self.process.wait_until_released().fuse();
        pin_mut!(applied, released);
        select_biased! {
            applied = applied => applied.ok().flatten(),
            () = released => None,
        }
    }

    async fn apply_event(&self, stream_id: ResponseStreamId, event: response_event::Type) {
        self.update(move |controller, ctx| {
            controller.apply_external_harness_event(
                &stream_id,
                ResponseEvent {
                    r#type: Some(event),
                },
                ctx,
            );
        })
        .await;
    }
}

/// A turn no conversation shows.
fn unshown_turn() -> ExternalHarnessTurn {
    let request_id = Uuid::new_v4().to_string();
    let stream_id = ResponseStreamId::for_shared_session(&StreamInit {
        request_id: request_id.clone(),
        ..Default::default()
    });
    ExternalHarnessTurn {
        stream_id,
        request_id,
    }
}

#[async_trait]
impl TurnHost for LocalTurnHost {
    /// Once the session is released, a stream the running turn asks for is one nothing shows,
    /// and no further turn begins.
    async fn begin_turn(&self, initiator: Option<ParticipantId>) -> Result<ExternalHarnessTurn> {
        let conversation_id = self.conversation_id;
        let begun = self
            .update(move |controller, ctx| {
                if let Some(initiator) = initiator {
                    controller.set_current_response_initiator(initiator);
                }
                controller.begin_external_harness_turn(conversation_id, None, ctx)
            })
            .await;
        match begun {
            Some(turn) => {
                turn.map_err(|error| anyhow!("could not open conversation turn: {error}"))
            }
            None if self.turn_state.is_in_turn() => Ok(unshown_turn()),
            None => Err(anyhow!("the session was closed")),
        }
    }

    async fn on_prompt_submitted(&self) {}

    async fn apply_actions(
        &self,
        stream_id: &ResponseStreamId,
        actions: Vec<ClientAction>,
    ) -> Result<()> {
        if actions.is_empty() {
            return Ok(());
        }
        self.apply_event(
            stream_id.clone(),
            response_event::Type::ClientActions(response_event::ClientActions { actions }),
        )
        .await;
        Ok(())
    }

    async fn finish_turn(
        &self,
        stream_id: ResponseStreamId,
        finished: StreamFinished,
    ) -> Result<()> {
        if let Some(stream_finished::Reason::InternalError(error)) = finished.reason {
            let failure = LocalAgentFailure::Turn(error.message);
            self.update(move |controller, ctx| {
                controller.fail_local_agent_turn(&stream_id, failure, ctx);
            })
            .await;
            return Ok(());
        }
        self.apply_event(stream_id, response_event::Type::Finished(finished))
            .await;
        Ok(())
    }

    async fn cancel_turn(&self, stream_id: ResponseStreamId, by: TurnCancellation) {
        let reason = match by {
            TurnCancellation::FollowUp => CancellationReason::FollowUpSubmitted {
                is_for_same_conversation: true,
            },
            TurnCancellation::Interrupt => CancellationReason::ManuallyCancelled,
        };
        let _ = self
            .update(move |controller, ctx| {
                controller.cancel_external_harness_turn(&stream_id, reason, ctx);
            })
            .await;
    }

    async fn mark_conversation_cancelled(&self) {
        let conversation_id = self.conversation_id;
        let _ = self
            .update(move |controller, ctx| {
                controller.mark_external_harness_conversation_cancelled(conversation_id, ctx);
            })
            .await;
    }

    async fn capture_snapshot(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    async fn interrupt_terminal(&self) {
        self.process.kill();
    }

    async fn show_queued_prompt(&self, prompt: &ExternalHarnessPrompt) -> Option<QueuedQueryId> {
        let conversation_id = self.conversation_id;
        let prompt = prompt.clone();
        self.update(move |controller, ctx| {
            controller.show_external_harness_prompt_queued(conversation_id, &prompt, ctx)
        })
        .await
    }

    async fn hide_queued_prompt(&self, query_id: QueuedQueryId) {
        let conversation_id = self.conversation_id;
        let _ = self
            .update(move |controller, ctx| {
                controller.hide_external_harness_prompt_queued(conversation_id, query_id, ctx);
            })
            .await;
    }

    async fn turn_driver_stopped(&self) {
        let _ = self
            .update(|controller, _| controller.release_external_harness_sinks())
            .await;
    }

    /// A block shows the prompt its exchange opened with and no other, so a steered prompt left
    /// in the running exchange would not show at all.
    fn opens_stream_for_steer(&self) -> bool {
        true
    }

    fn unsolicited_update_quiet_timeout(&self) -> Option<Duration> {
        Some(UNSOLICITED_UPDATE_QUIET_TIMEOUT)
    }
}

/// Turn telemetry is reported to the server, which a local session never talks to.
struct NoTelemetry;

impl TurnTelemetry for NoTelemetry {
    fn action(&self, _: AcpActionEvent, _: &'static str, _: DateTime<Utc>, _: bool) {}
}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
