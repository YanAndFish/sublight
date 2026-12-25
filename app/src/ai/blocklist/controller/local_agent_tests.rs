use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ai_types::EntrypointType;
use instant::Instant;
use settings::Setting as _;
use warp_core::offline::override_offline;
use warp_features::FeatureFlag;
use warp_files::FileModel;
use warp_multi_agent_api::message::Message as MessageKind;
use warp_util::path::resolve_executable;
use warpui::r#async::Timer;
use warpui::keymap::Keystroke;
use warpui::{App, AppContext, EntityId, ModelHandle, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::agent::{AIAgentExchangeId, AIAgentOutputStatus, FinishedAIAgentOutput};
use crate::ai::agent_sdk::driver::harness::acp::local::link::{AgentKind, SessionLink};
use crate::ai::agent_sdk::driver::harness::acp::local::options::{
    OptionCategory, OptionChoice, OptionMenu, OptionValue, model_menu,
};
use crate::ai::agent_sdk::driver::harness::acp::local::{PermissionSubject, STOP_CANCEL_DEADLINE};
use crate::ai::blocklist::agent_view::agent_input_footer::toolbar_item::AgentToolbarItemKind;
use crate::ai::blocklist::block::external_permission_prompt::{
    self, ExternalPermissionPrompt, ExternalPermissionPromptAction,
};
use crate::ai::blocklist::controller::RequestInput;
use crate::ai::blocklist::controller::response_stream::RecoveryBudget;
use crate::ai::blocklist::inline_action::code_diff_view::{CodeDiffState, CodeDiffView};
use crate::ai::blocklist::{CancellationRoute, QueuedQueryOrigin};
use crate::ai::native_harness::engine::AgentEngine;
use crate::editor::EditorAction;
use crate::offline_ui;
use crate::settings::AISettings;
use crate::terminal::TerminalView;
use crate::terminal::profile_model_selector::{ProfileModelSelector, ProfileModelSelectorAction};
use crate::terminal::view::queued_prompts_panel::QueuedPromptsPanelAction;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

const FAKE_AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/ai/agent_sdk/driver/harness/acp/testdata/local_fake_agent.mjs"
);

const PROMPT: &str = "tidy the notes";

/// Bounds every wait on the agent, so a session that goes wrong fails its test instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(30);

fn fake_agent(flags: &[&str]) -> LocalAgentLaunch {
    assert!(
        resolve_executable("node").is_some(),
        "the local agent tests run their fake agent with Node.js; install it and put `node` on PATH"
    );
    LocalAgentLaunch {
        kind: AgentKind::OPENCODE,
        program: "node".to_owned(),
        args: std::iter::once(FAKE_AGENT)
            .chain(flags.iter().copied())
            .map(str::to_owned)
            .collect(),
        cwd: std::env::temp_dir(),
        path_env: None,
        cancels_on_reject: true,
    }
}

/// Where a fake agent logs every message it receives, through `--log`.
struct WireLog(PathBuf);

impl WireLog {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("local-agent-wire-{}.jsonl", uuid::Uuid::new_v4())))
    }

    fn flag(&self) -> String {
        self.0.display().to_string()
    }

    /// The methods of the messages the agent received, in order.
    fn methods_received(&self) -> Vec<String> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                (entry["dir"] == "in")
                    .then(|| entry["msg"]["method"].as_str().map(str::to_owned))
                    .flatten()
            })
            .collect()
    }

    /// The values of the `session/set_config_option` requests the agent received, in order.
    fn settings_received(&self) -> Vec<String> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                (entry["dir"] == "in" && entry["msg"]["method"] == "session/set_config_option")
                    .then(|| entry["msg"]["params"]["value"].as_str().map(str::to_owned))
                    .flatten()
            })
            .collect()
    }

    /// Every message the agent received (`"in"`) or sent (`"out"`), in order.
    fn entries(&self) -> Vec<(String, serde_json::Value)> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut entry: serde_json::Value = serde_json::from_str(line).unwrap();
                (
                    entry["dir"].as_str().unwrap().to_owned(),
                    entry["msg"].take(),
                )
            })
            .collect()
    }

    /// How many times `text` reached the agent in a prompt.
    fn times_prompted(&self, text: &str) -> usize {
        self.entries()
            .iter()
            .filter(|(dir, msg)| dir == "in" && msg["method"] == "session/prompt")
            .flat_map(|(_, msg)| msg["params"]["prompt"].as_array().cloned())
            .flatten()
            .filter(|block| {
                block["text"]
                    .as_str()
                    .is_some_and(|sent| sent.contains(text))
            })
            .count()
    }

    /// Where the agent received its first `session/cancel`.
    fn cancel_received(&self) -> Option<usize> {
        self.entries()
            .iter()
            .position(|(dir, msg)| dir == "in" && msg["method"] == "session/cancel")
    }

    /// Where the agent reported `tool_call_id` with `status`.
    fn reported(&self, tool_call_id: &str, status: &str) -> Option<usize> {
        self.entries().iter().position(|(dir, msg)| {
            let update = &msg["params"]["update"];
            dir == "out" && update["toolCallId"] == tool_call_id && update["status"] == status
        })
    }

    /// Where the agent answered the last `session/prompt` it received, and the stop reason it
    /// gave.
    fn last_prompt_answer(&self) -> Option<(usize, String)> {
        let entries = self.entries();
        let prompt_id = entries
            .iter()
            .rev()
            .find(|(dir, msg)| dir == "in" && msg["method"] == "session/prompt")
            .map(|(_, msg)| msg["id"].clone())?;
        entries.iter().enumerate().find_map(|(index, (dir, msg))| {
            (dir == "out" && msg["id"] == prompt_id && msg.get("method").is_none())
                .then(|| msg["result"]["stopReason"].as_str())
                .flatten()
                .map(|stop_reason| (index, stop_reason.to_owned()))
        })
    }

    /// The outcome the agent's permission request for `tool_call_id` was answered with.
    fn permission_answer(&self, tool_call_id: &str) -> Option<serde_json::Value> {
        let entries = self.entries();
        let request_id = entries
            .iter()
            .find(|(dir, msg)| {
                dir == "out"
                    && msg["method"] == "session/request_permission"
                    && msg["params"]["toolCall"]["toolCallId"] == tool_call_id
            })
            .map(|(_, msg)| msg["id"].clone())?;
        entries.into_iter().find_map(|(dir, mut msg)| {
            (dir == "in" && msg.get("method").is_none() && msg["id"] == request_id)
                .then(|| msg["result"]["outcome"].take())
        })
    }
}

impl Drop for WireLog {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The fake agent's sessions, kept in a file across its runs through `--sessions`.
struct AgentSessions(PathBuf);

impl AgentSessions {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "local-agent-sessions-{}.json",
            uuid::Uuid::new_v4()
        )))
    }

    fn flag(&self) -> String {
        self.0.display().to_string()
    }

    fn read(&self) -> serde_json::Map<String, serde_json::Value> {
        std::fs::read(&self.0)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, sessions: serde_json::Map<String, serde_json::Value>) {
        std::fs::write(&self.0, serde_json::to_vec(&sessions).unwrap()).unwrap();
    }

    fn updated_at(&self, session_id: &str) -> Option<String> {
        self.read()
            .get(session_id)?
            .get("updatedAt")?
            .as_str()
            .map(str::to_owned)
    }

    /// Updates the session the way a turn run outside the app would.
    fn touch(&self, session_id: &str) {
        let mut sessions = self.read();
        sessions[session_id]["updatedAt"] = "2099-01-01T00:00:00.000Z".into();
        self.write(sessions);
    }

    fn remove(&self, session_id: &str) {
        let mut sessions = self.read();
        sessions.remove(session_id);
        self.write(sessions);
    }

    /// Changes the session's model the way the agent's own interface would.
    fn set_model(&self, session_id: &str, model: &str) {
        let mut sessions = self.read();
        sessions[session_id]["model"] = model.into();
        self.write(sessions);
    }
}

impl Drop for AgentSessions {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the controller told its subscribers.
#[derive(Debug, Clone, PartialEq)]
enum Emitted {
    SentRequest { is_queued_prompt: bool },
    FinishedReceivingOutput(AIConversationId),
}

struct Pane {
    terminal: ViewHandle<TerminalView>,
    controller: ModelHandle<BlocklistAIController>,
    emitted: Rc<RefCell<Vec<Emitted>>>,
    links_dir: PathBuf,
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.links_dir);
    }
}

impl Pane {
    /// A pane whose prompts go to the fake agent run with `flags`.
    fn new(app: &mut App, flags: &[&str]) -> Self {
        initialize_app_for_terminal_view(app);
        set_engine(app, AgentEngine::ExternalAgent);
        // The diff of an edit the agent made is drawn from its payload by the code views.
        app.add_singleton_model(FileModel::new);
        app.update(external_permission_prompt::init);
        Self::another(app, flags)
    }

    /// A pane in a window of its own, in an app a first pane has set up.
    fn another(app: &mut App, flags: &[&str]) -> Self {
        let terminal = add_window_with_terminal(app, None);
        let controller = terminal.read(app, |view, _| view.ai_controller().clone());
        let links_dir =
            std::env::temp_dir().join(format!("local-agent-links-{}", uuid::Uuid::new_v4()));
        controller.update(app, |controller, _| {
            controller.local_agent.links = SessionLinks::at(links_dir.clone());
        });
        let pane = Self {
            terminal,
            controller,
            emitted: Rc::default(),
            links_dir,
        };
        pane.use_agent(app, flags);
        let emitted = pane.emitted.clone();
        app.update(|ctx| {
            ctx.subscribe_to_model(&pane.controller, move |_, event, _| match event {
                BlocklistAIControllerEvent::SentRequest {
                    is_queued_prompt, ..
                } => emitted.borrow_mut().push(Emitted::SentRequest {
                    is_queued_prompt: *is_queued_prompt,
                }),
                BlocklistAIControllerEvent::FinishedReceivingOutput {
                    conversation_id, ..
                } => emitted
                    .borrow_mut()
                    .push(Emitted::FinishedReceivingOutput(*conversation_id)),
                _ => {}
            });
        });
        pane
    }

    /// Runs the sessions started from now on with `flags`.
    fn use_agent(&self, app: &mut App, flags: &[&str]) {
        self.use_launch(app, fake_agent(flags));
    }

    /// Hands the sessions started from now on `servers`, a `{name: config}` object, as the MCP
    /// servers the app runs.
    fn use_mcp_servers(&self, app: &mut App, servers: serde_json::Value) {
        self.controller.update(app, |controller, _| {
            controller.local_agent.mcp = serde_json::from_value(servers).unwrap();
        });
    }

    fn use_launch(&self, app: &mut App, launch: LocalAgentLaunch) {
        self.controller.update(app, |controller, _| {
            controller.local_agent.launch = Some(launch);
        });
    }

    /// Submits `query` as a new conversation and returns it.
    fn prompt_new_conversation(&self, app: &mut App, query: &str) -> AIConversationId {
        self.controller.update(app, |controller, ctx| {
            controller.send_user_query_in_new_conversation(
                query.to_owned(),
                None,
                EntrypointType::UserInitiated,
                None,
                ctx,
            );
            BlocklistAIHistoryModel::as_ref(ctx)
                .active_conversation_id(controller.terminal_surface_id)
                .expect("the prompt opened a conversation")
        })
    }

    fn prompt(&self, app: &mut App, id: AIConversationId, query: &str) {
        self.controller.update(app, |controller, ctx| {
            assert!(controller.send_user_query_in_conversation(query.to_owned(), id, None, ctx));
        });
    }

    fn agent_pid(&self, app: &App) -> Option<u32> {
        self.controller.read(app, |controller, _| {
            controller
                .local_agent
                .binding
                .as_ref()?
                .session
                .as_ref()?
                .pid()
        })
    }

    async fn wait_for_agent_pid(&self, app: &App) -> u32 {
        wait_until(app, "the agent is running", |_| {
            self.agent_pid(app).is_some()
        })
        .await;
        self.agent_pid(app).unwrap()
    }

    fn emitted(&self) -> Vec<Emitted> {
        self.emitted.borrow().clone()
    }

    fn link(&self, ctx: &AppContext, id: AIConversationId) -> Option<SessionLink> {
        self.controller.as_ref(ctx).local_agent.links.load(id)
    }

    /// Waits until the conversation's link records the session as the agent last updated it.
    async fn wait_for_link(
        &self,
        app: &App,
        id: AIConversationId,
        sessions: &AgentSessions,
    ) -> SessionLink {
        wait_until(app, "the link records the session's last update", |ctx| {
            self.link(ctx, id).is_some_and(|link| {
                link.updated_at.is_some()
                    && !link.turn_open
                    && link.updated_at == sessions.updated_at(&link.session_id)
            })
        })
        .await;
        app.read(|ctx| self.link(ctx, id)).unwrap()
    }

    /// Runs a turn of another conversation in the pane, which stops the agent serving `id`.
    async fn serve_another_conversation(&self, app: &mut App, id: AIConversationId) {
        let other = self.prompt_new_conversation(app, "something else");
        assert_ne!(other, id);
        wait_until(app, "the other conversation is answered", |ctx| {
            status(ctx, other) == ConversationStatus::Success
        })
        .await;
    }

    /// Sends a follow-up to `id` and waits for its turn to end.
    async fn follow_up(&self, app: &mut App, id: AIConversationId, query: &str) {
        self.prompt(app, id, query);
        wait_until(app, "the follow-up is answered", |ctx| {
            count(&transcript(ctx, id), "agent: Done.") == 2
                && status(ctx, id) == ConversationStatus::Success
        })
        .await;
    }

    /// Stops the running turn the way the status bar's Stop button and ctrl-c do.
    fn press_stop(&self, app: &mut App) {
        let status_bar = self.terminal.read(app, |terminal, ctx| {
            terminal.input().as_ref(ctx).agent_status_bar().clone()
        });
        status_bar.update(app, |status_bar, ctx| status_bar.handle_ctrl_c(ctx));
    }

    /// Presses ctrl-c in the pane's input.
    fn press_ctrl_c_in_input(&self, app: &mut App) {
        let editor = self.terminal.read(app, |terminal, ctx| {
            terminal.input().as_ref(ctx).editor().clone()
        });
        editor.update(app, |editor, ctx| {
            editor.handle_action(&EditorAction::CtrlC, ctx)
        });
    }

    /// Opens the conversation `id` in this pane, the way opening it from the conversation list
    /// does while another pane shows it: a copy is restored here and made the pane's active one.
    fn open_conversation(&self, app: &mut App, id: AIConversationId) {
        let surface = app.read(|ctx| self.surface(ctx));
        app.update(|ctx| {
            let history = BlocklistAIHistoryModel::handle(ctx);
            let conversation = history.as_ref(ctx).conversation(&id).unwrap().clone();
            history.update(ctx, |history, ctx| {
                history.restore_conversations(surface, vec![conversation], ctx);
                history.set_active_conversation_id(id, surface, ctx);
            });
        });
    }

    /// The rows the queue shows for the conversation, as their prompts.
    fn queued(&self, ctx: &AppContext, id: AIConversationId) -> Vec<String> {
        QueuedQueryModel::as_ref(ctx)
            .queue(id)
            .iter()
            .map(|row| row.text().to_owned())
            .collect()
    }

    /// Clicks the "Send now" button of the queued row showing `prompt`.
    fn send_now(&self, app: &mut App, id: AIConversationId, prompt: &str) {
        let row = app.read(|ctx| {
            QueuedQueryModel::as_ref(ctx)
                .queue(id)
                .iter()
                .find(|row| row.text() == prompt)
                .map(|row| row.id())
                .expect("the row is queued")
        });
        let panel = self.terminal.read(app, |terminal, ctx| {
            terminal
                .input()
                .as_ref(ctx)
                .queued_prompts_panel()
                .cloned()
                .expect("the queued prompts panel is enabled")
        });
        panel.update(app, |panel, ctx| {
            panel.handle_action(&QueuedPromptsPanelAction::SendNow(row), ctx);
        });
    }

    /// The permission prompts on screen in the pane.
    fn shown_prompts(&self, ctx: &AppContext) -> Vec<ViewHandle<ExternalPermissionPrompt>> {
        ctx.views_of_type::<ExternalPermissionPrompt>(self.terminal.window_id(ctx))
            .unwrap_or_default()
            .into_iter()
            .filter(|prompt| prompt.as_ref(ctx).is_asking())
            .collect()
    }

    /// What the conversation's current permission request is about, and the exchange whose block
    /// shows it.
    fn current_request(
        &self,
        ctx: &AppContext,
        id: AIConversationId,
    ) -> Option<(PermissionSubject, AIAgentExchangeId)> {
        self.controller
            .as_ref(ctx)
            .external_permission_requests()
            .as_ref(ctx)
            .current(id)
            .map(|request| (request.prompt.subject.clone(), request.exchange_id))
    }

    fn waiting_requests(&self, ctx: &AppContext, id: AIConversationId) -> usize {
        self.controller
            .as_ref(ctx)
            .external_permission_requests()
            .as_ref(ctx)
            .waiting(id)
    }

    /// Waits until the one prompt on screen asks about `subject`, and returns it.
    async fn wait_for_prompt(
        &self,
        app: &App,
        id: AIConversationId,
        subject: impl Fn(&PermissionSubject) -> bool,
    ) -> ViewHandle<ExternalPermissionPrompt> {
        wait_until(app, "the permission prompt shows", |ctx| {
            self.shown_prompts(ctx).len() == 1
                && self
                    .current_request(ctx, id)
                    .is_some_and(|(asked, _)| subject(&asked))
        })
        .await;
        app.read(|ctx| self.shown_prompts(ctx).remove(0))
    }

    fn press(&self, app: &mut App, prompt: &ViewHandle<ExternalPermissionPrompt>, key: &str) {
        let window_id = app.read(|ctx| self.terminal.window_id(ctx));
        let handled = app
            .dispatch_keystroke(
                window_id,
                &[prompt.id()],
                &Keystroke::parse(key).expect("a valid keystroke"),
                false,
            )
            .expect("the keystroke is dispatched");
        assert!(handled, "`{key}` is bound in the prompt");
    }

    /// Picks the option at `index` the way clicking its button does.
    fn click_option(
        &self,
        app: &mut App,
        prompt: &ViewHandle<ExternalPermissionPrompt>,
        index: usize,
    ) {
        prompt.update(app, |prompt, ctx| {
            prompt.handle_action(&ExternalPermissionPromptAction::Choose(index), ctx);
        });
    }

    /// Opens a new conversation without a prompt, as entering the Agent view for one does.
    fn open_new_conversation(&self, app: &mut App) -> AIConversationId {
        self.controller.update(app, |controller, ctx| {
            let surface = controller.terminal_surface_id;
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                let id = history.start_new_conversation(surface, false, false, false, ctx);
                history.set_active_conversation_id(id, surface, ctx);
                id
            })
        })
    }

    fn surface(&self, ctx: &AppContext) -> EntityId {
        self.controller.as_ref(ctx).terminal_surface_id
    }

    /// What the model chip offers for the pane's active conversation.
    fn model_chip(&self, ctx: &AppContext) -> Option<OptionMenu> {
        model_menu(self.surface(ctx), ctx)
    }

    fn current_model(&self, ctx: &AppContext) -> Option<String> {
        self.model_chip(ctx)?.current.map(|value| value.value)
    }

    /// The model chip of the conversation `id`, whether or not it is active.
    fn model_chip_of(&self, ctx: &AppContext, id: AIConversationId) -> Option<OptionMenu> {
        self.controller
            .as_ref(ctx)
            .local_agent
            .options
            .as_ref(ctx)
            .state()
            .menu(id, false, &OptionCategory::Model)
    }

    fn has_unsettled_choice(&self, ctx: &AppContext, id: AIConversationId) -> bool {
        self.controller
            .as_ref(ctx)
            .local_agent
            .options
            .as_ref(ctx)
            .state()
            .has_unsettled_choice(id)
    }

    fn shows_model_chip(&self, ctx: &AppContext) -> bool {
        !offline_ui::hides_agent_toolbar_item(
            &AgentToolbarItemKind::ModelSelector,
            self.surface(ctx),
            ctx,
        )
    }

    /// The pane's model selector views: the Agent view toolbar's and the terminal input's.
    fn model_selectors(&self, ctx: &AppContext) -> Vec<ViewHandle<ProfileModelSelector>> {
        ctx.views_of_type::<ProfileModelSelector>(self.terminal.window_id(ctx))
            .unwrap_or_default()
    }

    /// Picks `model` in the model menu the way clicking it does.
    fn pick_model(&self, app: &mut App, model: &str) {
        let selector = app.read(|ctx| self.model_selectors(ctx).remove(0));
        let action = ProfileModelSelectorAction::SelectLocalAgentOption(fake_model(model));
        selector.update(app, |selector, ctx| selector.handle_action(&action, ctx));
    }

    /// Whether the pane's shell ran a command containing `command`.
    fn ran_in_pane(&self, ctx: &AppContext, command: &str) -> bool {
        self.controller
            .as_ref(ctx)
            .terminal_model
            .lock()
            .block_list()
            .blocks()
            .iter()
            .any(|block| block.command_to_string().contains(command))
    }
}

/// Sets the engine that answers the conversations no engine has answered yet.
fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn fake_model(model: &str) -> OptionChoice {
    let name = match model {
        "provider/model-a" => "provider/Model A",
        "provider/model-b" => "provider/Model B",
        other => other,
    };
    OptionChoice {
        category: OptionCategory::Model,
        value: OptionValue {
            value: model.to_owned(),
            name: name.to_owned(),
        },
    }
}

/// The lines of the conversation's transcript from its last `user: {query}` on.
fn turn_of(ctx: &AppContext, id: AIConversationId, query: &str) -> Vec<String> {
    let transcript = transcript(ctx, id);
    let start = transcript
        .iter()
        .rposition(|line| *line == format!("user: {query}"))
        .unwrap_or_else(|| panic!("no turn for {query:?}: {transcript:#?}"));
    transcript[start..].to_vec()
}

fn is_command(command: &'static str) -> impl Fn(&PermissionSubject) -> bool {
    move |subject| *subject == PermissionSubject::Command(command.to_owned())
}

fn is_edit_of_notes(subject: &PermissionSubject) -> bool {
    matches!(subject, PermissionSubject::Edits(edits)
        if edits.len() == 1 && edits[0].path.ends_with("notes.txt"))
}

fn latest_exchange(ctx: &AppContext, id: AIConversationId) -> Option<AIAgentExchangeId> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)?
        .latest_visible_exchange()
        .map(|exchange| exchange.id)
}

fn blocked_on(title: &str) -> ConversationStatus {
    ConversationStatus::Blocked {
        blocked_action: format!("Needs your permission: {title}"),
    }
}

/// Lets the app run until `done` holds, failing the test after about [`TIMEOUT`].
async fn wait_until(app: &App, what: &str, done: impl Fn(&AppContext) -> bool) {
    const POLL: Duration = Duration::from_millis(10);
    for _ in 0..TIMEOUT.as_millis() / POLL.as_millis() {
        if app.read(&done) {
            return;
        }
        Timer::after(POLL).await;
    }
    panic!("{what} did not happen within {TIMEOUT:?}");
}

fn status(ctx: &AppContext, id: AIConversationId) -> ConversationStatus {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .expect("the conversation exists")
        .status()
        .clone()
}

/// The conversation's messages in order, one line each.
fn transcript(ctx: &AppContext, id: AIConversationId) -> Vec<String> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .and_then(|conversation| conversation.get_root_task())
        .into_iter()
        .flat_map(|task| task.messages())
        .filter_map(|message| match &message.message {
            Some(MessageKind::UserQuery(query)) => Some(format!("user: {}", query.query)),
            Some(MessageKind::AgentOutput(output)) => Some(format!("agent: {}", output.text)),
            _ => None,
        })
        .collect()
}

/// The prompt each of the conversation's blocks is headed by, in order. A block shows the first
/// input of its exchange.
fn block_prompts(ctx: &AppContext, id: AIConversationId) -> Vec<String> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .unwrap()
        .root_task_exchanges()
        .filter_map(|exchange| exchange.input.first()?.user_query())
        .collect()
}

fn count(lines: &[String], wanted: &str) -> usize {
    lines.iter().filter(|line| *line == wanted).count()
}

/// The card the conversation's latest turn failed with: its title, message, and actions.
fn failure_card(
    ctx: &AppContext,
    id: AIConversationId,
) -> Option<(String, String, Vec<ChatGPTSubscriptionErrorActionKind>)> {
    let conversation = BlocklistAIHistoryModel::as_ref(ctx).conversation(&id)?;
    match &conversation.latest_exchange()?.output_status {
        AIAgentOutputStatus::Finished {
            finished_output:
                FinishedAIAgentOutput::Error {
                    error:
                        RenderableAIError::ChatGPTSubscriptionError {
                            title,
                            message,
                            actions,
                            ..
                        },
                    ..
                },
        } => Some((
            title.clone(),
            message.clone(),
            actions.iter().map(|action| action.kind.clone()).collect(),
        )),
        _ => None,
    }
}

fn exchange_cancel_reasons(ctx: &AppContext, id: AIConversationId) -> Vec<CancellationReason> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .unwrap()
        .root_task_exchanges()
        .filter_map(|exchange| exchange.output_status.cancel_reason().copied())
        .collect()
}

fn is_running(pid: u32) -> bool {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
    nix::sys::signal::kill(pid, None).is_ok()
}

async fn wait_for_exit(app: &App, pid: u32) {
    wait_until(app, "the agent exits", |_| !is_running(pid)).await;
}

#[test]
fn a_prompt_in_a_new_conversation_is_answered_by_the_local_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        app.read(|ctx| {
            assert_eq!(
                transcript(ctx, id),
                [format!("user: {PROMPT}")],
                "the prompt shows before the agent starts"
            );
            assert!(
                !pane
                    .controller
                    .as_ref(ctx)
                    .has_active_stream_for_conversation(id, ctx),
                "nothing is requested from the server"
            );
        });
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted().len() == 2
        })
        .await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert_eq!(transcript.first(), Some(&format!("user: {PROMPT}")));
            assert!(
                transcript.contains(&format!("agent: Working on: {PROMPT}")),
                "{transcript:#?}"
            );
            assert_eq!(transcript.last().map(String::as_str), Some("agent: Done."));
        });
        assert_eq!(
            pane.emitted(),
            [
                Emitted::SentRequest {
                    is_queued_prompt: false
                },
                Emitted::FinishedReceivingOutput(id),
            ]
        );
    });
}

#[test]
fn a_follow_up_sent_mid_turn_joins_the_turn_instead_of_cancelling_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "100"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;

        // A queued prompt is sent the way the input sends it: after cancelling the conversation's
        // progress to make way for it.
        pane.controller.update(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                id,
                CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: true,
                },
                ctx,
            );
        });
        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            let echo = transcript
                .iter()
                .position(|line| line == "user: and sort them")
                .expect("the follow-up is shown");
            let reply = transcript
                .iter()
                .position(|line| line == "agent: Steered: and sort them")
                .expect("the agent took the follow-up into its turn");
            assert!(echo < reply, "{transcript:#?}");
            assert_eq!(count(&transcript, "agent: Done."), 1, "{transcript:#?}");
            assert_eq!(exchange_cancel_reasons(ctx, id), []);
            assert_eq!(
                block_prompts(ctx, id),
                [PROMPT, "and sort them"],
                "the follow-up heads a block of its own"
            );
        });
    });
}

#[test]
fn a_queued_compact_and_reaches_the_local_agent_as_plain_text() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        let queued = "/compact-and keep going";
        let row = QueuedQueryModel::handle(&app).update(&mut app, |queue, ctx| {
            queue.append(
                id,
                QueuedQuery::new(queued.to_owned(), QueuedQueryOrigin::QueueSlashCommand),
                ctx,
            )
        });
        let input = pane
            .terminal
            .read(&app, |terminal, _| terminal.input().clone());
        input.update(&mut app, |input, ctx| {
            input.submit_queued_prompt(queued.to_owned(), id, row, ctx);
        });

        wait_until(&app, "the agent answers the queued prompt", |ctx| {
            transcript(ctx, id).contains(&format!("agent: Working on: {queued}"))
        })
        .await;
    });
}

#[test]
fn edits_the_agent_made_show_as_view_only_diffs() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        let diffs = app.read(|ctx| {
            ctx.views_of_type::<CodeDiffView>(pane.terminal.window_id(ctx))
                .unwrap_or_default()
        });
        // The agent's edit to notes.txt and the file it created.
        assert_eq!(diffs.len(), 2);
        for diff in diffs {
            diff.read(&app, |diff, _| {
                // Only a diff waiting for the user offers Accept, Refine and Edit, and every
                // way to accept or edit one is refused in view-only mode.
                assert!(
                    matches!(diff.state(), CodeDiffState::ViewOnly { .. }),
                    "{:?}",
                    diff.state()
                );
            });
        }
    });
}

#[test]
fn a_follow_up_after_the_turn_ended_runs_in_the_same_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the second turn ends", |ctx| {
            count(&transcript(ctx, id), "agent: Done.") == 2
                && status(ctx, id) == ConversationStatus::Success
        })
        .await;

        assert_eq!(pane.agent_pid(&app), Some(pid));
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(transcript.contains(&"user: and sort them".to_owned()));
            // The agent reports the servers it was given once per session.
            assert_eq!(
                count(&transcript, "agent: mcpServers: []"),
                1,
                "{transcript:#?}"
            );
        });
    });
}

#[test]
fn stopping_a_turn_cancels_it_through_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "200"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        let route = pane.controller.update(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress_routed(
                id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
        assert_eq!(route, CancellationRoute::ExternalHarness);
        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        })
        .await;

        app.read(|ctx| {
            assert!(!transcript(ctx, id).contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
        });
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

#[test]
fn the_status_bar_stop_ends_the_turn_through_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "200"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.press_stop(&mut app);

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
        });
        // The agent ended the stopped turn: a prompt sent now runs in the same session, and only
        // its own turn finishes.
        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the next prompt is answered", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        assert_eq!(pane.agent_pid(&app), Some(pid));
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert_eq!(count(&transcript, "agent: Done."), 1, "{transcript:#?}");
        });
    });
}

#[test]
fn a_prompt_for_another_conversation_stops_the_first_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let first_wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &["--delay-ms", "5000", "--log", &first_wire.flag()],
        );
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        let first_pid = pane.wait_for_agent_pid(&app).await;
        wait_until(&app, "the first agent starts answering", |ctx| {
            transcript(ctx, first)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;

        pane.use_agent(&mut app, &[]);
        let second = pane.prompt_new_conversation(&mut app, "something else");
        assert_ne!(first, second);

        app.read(|ctx| {
            assert_eq!(status(ctx, first), ConversationStatus::Cancelled);
            assert_eq!(
                exchange_cancel_reasons(ctx, first),
                [CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: false
                }]
            );
        });
        assert!(
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(first))
        );
        wait_for_exit(&app, first_pid).await;
        assert!(
            first_wire
                .methods_received()
                .contains(&"session/cancel".to_owned()),
            "the first agent's turn was cancelled before it was let go"
        );
        wait_until(&app, "the second conversation is answered", |ctx| {
            status(ctx, second) == ConversationStatus::Success
        })
        .await;
        let second_pid = pane.wait_for_agent_pid(&app).await;
        assert_ne!(second_pid, first_pid);

        // The stopped session leaves both conversations alone: the second keeps its session.
        pane.prompt(&mut app, second, "and then");
        wait_until(&app, "the follow-up is answered", |ctx| {
            count(&transcript(ctx, second), "agent: Done.") == 2
                && status(ctx, second) == ConversationStatus::Success
        })
        .await;
        assert_eq!(pane.agent_pid(&app), Some(second_pid));
        app.read(|ctx| {
            assert_eq!(status(ctx, first), ConversationStatus::Cancelled);
            assert!(failure_card(ctx, first).is_none());
        });
    });
}

fn exchange_count(ctx: &AppContext, id: AIConversationId) -> usize {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .unwrap()
        .exchange_count()
}

#[test]
fn a_session_let_go_mid_turn_is_killed_only_once_the_agent_has_answered_its_cancel() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--delay-ms",
                "500",
                "--wind-down-ms",
                "100",
                "--log",
                &wire.flag(),
            ],
        );
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        let pid = pane.wait_for_agent_pid(&app).await;
        wait_until(&app, "the agent runs its command", |_| {
            wire.reported("call_1", "in_progress").is_some()
        })
        .await;
        let exchanges = app.read(|ctx| exchange_count(ctx, first));

        pane.use_agent(&mut app, &[]);
        pane.prompt_new_conversation(&mut app, "something else");
        wait_for_exit(&app, pid).await;

        let cancel = wire.cancel_received().expect("the turn was cancelled");
        let aborted = wire
            .reported("call_1", "failed")
            .expect("the agent reported its command aborted");
        let (answered, stop_reason) = wire
            .last_prompt_answer()
            .expect("the agent answered the prompt before it was killed");
        assert!(
            cancel < aborted && aborted < answered,
            "{:#?}",
            wire.entries()
        );
        assert_eq!(stop_reason, "cancelled");
        app.read(|ctx| {
            assert_eq!(status(ctx, first), ConversationStatus::Cancelled);
            assert!(
                !transcript(ctx, first).contains(&"agent: Stopping.".to_owned()),
                "what the agent sent once let go stays out of the conversation"
            );
            assert_eq!(exchange_count(ctx, first), exchanges);
        });
    });
}

#[test]
fn quitting_mid_turn_kills_the_agent_once_it_has_answered_its_cancel() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--delay-ms",
                "100",
                "--wind-down-ms",
                "100",
                "--log",
                &wire.flag(),
            ],
        );
        pane.prompt_new_conversation(&mut app, PROMPT);
        let pid = pane.wait_for_agent_pid(&app).await;
        wait_until(&app, "the agent runs its command", |_| {
            wire.reported("call_1", "in_progress").is_some()
        })
        .await;

        // Blocks the foreground thread, as the app's exit does.
        let quitting = Instant::now();
        pane.controller.read(&app, |controller, _| {
            controller
                .local_agent
                .binding
                .as_ref()
                .and_then(|binding| binding.session.as_ref())
                .expect("the session is running")
                .stop_before_quit();
        });
        let waited = quitting.elapsed();

        assert!(!is_running(pid));
        assert!(waited < STOP_CANCEL_DEADLINE, "quitting took {waited:?}");
        let cancel = wire.cancel_received().expect("the turn was cancelled");
        let (answered, stop_reason) = wire
            .last_prompt_answer()
            .expect("the agent answered the prompt before it was killed");
        assert!(cancel < answered, "{:#?}", wire.entries());
        assert_eq!(stop_reason, "cancelled");
    });
}

#[test]
fn deleting_the_conversation_stops_its_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.controller.update(&mut app, |controller, ctx| {
            let terminal_surface_id = controller.terminal_surface_id;
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.delete_conversation(id, Some(terminal_surface_id), ctx);
            });
        });

        wait_for_exit(&app, pid).await;
        assert_eq!(pane.agent_pid(&app), None);
    });
}

/// Asserts that the agent was told to cancel its turn, and answered, before it was killed.
fn assert_turn_cancelled_before_the_kill(wire: &WireLog) {
    let cancel = wire.cancel_received().expect("the turn was cancelled");
    let (answered, stop_reason) = wire
        .last_prompt_answer()
        .expect("the agent answered the prompt before it was killed");
    assert!(cancel < answered, "{:#?}", wire.entries());
    assert_eq!(stop_reason, "cancelled");
}

/// Lets the pane's conversations go with `clear` while its agent runs a command, as closing the
/// pane or clearing its blocks does, and checks what becomes of the turn.
async fn clear_the_pane_mid_turn(
    app: &mut App,
    clear: fn(&mut BlocklistAIHistoryModel, EntityId, &mut ModelContext<BlocklistAIHistoryModel>),
) {
    let wire = WireLog::new();
    let pane = Pane::new(
        app,
        &[
            "--delay-ms",
            "300",
            "--wind-down-ms",
            "50",
            "--log",
            &wire.flag(),
        ],
    );
    let id = pane.prompt_new_conversation(app, PROMPT);
    let pid = pane.wait_for_agent_pid(app).await;
    wait_until(app, "the agent runs its command", |_| {
        wire.reported("call_1", "in_progress").is_some()
    })
    .await;

    let surface = app.read(|ctx| pane.surface(ctx));
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx)
            .update(ctx, |history, ctx| clear(history, surface, ctx));
    });

    app.read(|ctx| {
        assert_eq!(status(ctx, id), ConversationStatus::Cancelled);
        assert_eq!(
            exchange_cancel_reasons(ctx, id),
            [CancellationReason::ManuallyCancelled]
        );
    });
    assert!(
        pane.emitted()
            .contains(&Emitted::FinishedReceivingOutput(id))
    );
    wait_for_exit(app, pid).await;
    assert_turn_cancelled_before_the_kill(&wire);
    assert_eq!(pane.agent_pid(app), None);
}

#[test]
fn closing_the_pane_mid_turn_ends_the_turn_cancelled_and_stops_the_agent_cleanly() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        clear_the_pane_mid_turn(&mut app, |history, surface, ctx| {
            history.clear_conversations_for_closed_terminal_surface(surface, ctx);
        })
        .await;
    });
}

#[test]
fn clearing_the_pane_mid_turn_ends_the_turn_cancelled_and_stops_the_agent_cleanly() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        clear_the_pane_mid_turn(&mut app, |history, surface, ctx| {
            history.clear_conversations_for_terminal_surface(surface, ctx);
        })
        .await;
    });
}

fn finished_outputs(pane: &Pane, id: AIConversationId) -> usize {
    pane.emitted()
        .iter()
        .filter(|emitted| **emitted == Emitted::FinishedReceivingOutput(id))
        .count()
}

#[test]
fn opening_the_conversation_in_another_pane_mid_turn_hands_it_over() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let first_wire = WireLog::new();
        let first = Pane::new(&mut app, &["--ask-permission", "--log", &first_wire.flag()]);
        let id = first.prompt_new_conversation(&mut app, PROMPT);
        first
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        let first_pid = first.wait_for_agent_pid(&app).await;
        let second = Pane::another(&mut app, &[]);

        second.open_conversation(&mut app, id);

        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::Cancelled);
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert_eq!(first.current_request(ctx, id), None);
            assert!(first.shown_prompts(ctx).is_empty());
        });
        assert_eq!(finished_outputs(&first, id), 1);
        wait_for_exit(&app, first_pid).await;
        assert_eq!(
            first_wire.permission_answer("call_1"),
            Some(serde_json::json!({"outcome": "cancelled"}))
        );
        assert_turn_cancelled_before_the_kill(&first_wire);

        second.prompt(&mut app, id, "and then");
        wait_until(&app, "the second pane's agent answers", |ctx| {
            status(ctx, id) == ConversationStatus::Success
                && turn_of(ctx, id, "and then").last().map(String::as_str) == Some("agent: Done.")
        })
        .await;

        let second_pid = second.wait_for_agent_pid(&app).await;
        assert_ne!(second_pid, first_pid);
        assert_eq!(first.agent_pid(&app), None);
        assert_eq!(
            finished_outputs(&first, id),
            1,
            "the first pane leaves the second pane's turn alone"
        );
        assert_eq!(finished_outputs(&second, id), 1);
        app.read(|ctx| assert_eq!(second.current_request(ctx, id), None));
    });
}

/// A pane whose agent holds the follow-up `and sort them` until the turn it is running for
/// `PROMPT` ends: the agent takes no steered prompt, and keeps on with its turn when told to
/// cancel it for the follow-up.
async fn hold_a_follow_up(app: &mut App, wire: &WireLog) -> (Pane, AIConversationId) {
    let pane = Pane::new(
        app,
        &[
            "--delay-ms",
            "100",
            "--no-steering",
            "--ignore-cancel",
            "--log",
            &wire.flag(),
        ],
    );
    let id = pane.prompt_new_conversation(app, PROMPT);
    wait_until(app, "the agent starts answering", |ctx| {
        transcript(ctx, id)
            .iter()
            .any(|line| line.starts_with("agent: Working on:"))
    })
    .await;
    pane.prompt(app, id, "and sort them");
    wait_until(app, "the agent holds the follow-up", |ctx| {
        pane.queued(ctx, id) == ["and sort them"]
    })
    .await;
    (pane, id)
}

#[test]
fn a_follow_up_held_by_a_session_that_is_let_go_goes_with_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let (pane, id) = hold_a_follow_up(&mut app, &wire).await;

        pane.use_agent(&mut app, &[]);
        pane.prompt_new_conversation(&mut app, "something else");

        app.read(|ctx| assert_eq!(pane.queued(ctx, id), Vec::<String>::new()));
        pane.prompt(&mut app, id, "try again");
        wait_until(&app, "the conversation's new session answers", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        pane.prompt(&mut app, id, "and then");
        wait_until(&app, "the next prompt is answered", |ctx| {
            let transcript = transcript(ctx, id);
            status(ctx, id) == ConversationStatus::Success
                && transcript.contains(&"user: and then".to_owned())
                && transcript.last().map(String::as_str) == Some("agent: Done.")
        })
        .await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert_eq!(
                count(&transcript, "user: and sort them"),
                0,
                "{transcript:#?}"
            );
            assert_eq!(count(&transcript, "agent: Done."), 2, "{transcript:#?}");
        });
    });
}

/// Waits for the turn that runs the held follow-up, and checks it reached the agent once.
async fn assert_the_held_follow_up_is_sent_once(
    app: &App,
    pane: &Pane,
    id: AIConversationId,
    wire: &WireLog,
) {
    wait_until(app, "the held follow-up is answered", |ctx| {
        count(&transcript(ctx, id), "agent: Done.") == 2
            && status(ctx, id) == ConversationStatus::Success
    })
    .await;
    assert_eq!(wire.times_prompted("and sort them"), 1);
    app.read(|ctx| {
        let transcript = transcript(ctx, id);
        assert_eq!(
            count(&transcript, "user: and sort them"),
            1,
            "{transcript:#?}"
        );
        assert_eq!(pane.queued(ctx, id), Vec::<String>::new());
    });
}

#[test]
fn a_follow_up_the_agent_holds_is_sent_once_when_the_turn_ends() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let (pane, id) = hold_a_follow_up(&mut app, &wire).await;

        assert_the_held_follow_up_is_sent_once(&app, &pane, id, &wire).await;
    });
}

#[test]
fn send_now_on_a_follow_up_the_agent_holds_leaves_it_to_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let wire = WireLog::new();
        let (pane, id) = hold_a_follow_up(&mut app, &wire).await;

        pane.send_now(&mut app, id, "and sort them");

        app.read(|ctx| assert_eq!(pane.queued(ctx, id), ["and sort them"]));
        assert_the_held_follow_up_is_sent_once(&app, &pane, id, &wire).await;
    });
}

#[test]
fn an_agent_that_requires_signing_in_ends_the_turn_with_the_sign_in_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--auth-required"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;

        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains(SIGN_IN_COMMAND), "{message}");
            assert_eq!(
                actions,
                [ChatGPTSubscriptionErrorActionKind::CopyText {
                    text: SIGN_IN_COMMAND.to_owned()
                }]
            );
        });
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        })
        .await;
    });
}

#[test]
fn a_missing_agent_ends_the_turn_with_the_install_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        pane.use_launch(
            &mut app,
            LocalAgentLaunch {
                kind: AgentKind::OPENCODE,
                program: "sublight-test-no-such-agent".to_owned(),
                args: Vec::new(),
                cwd: std::env::temp_dir(),
                path_env: Some("/nonexistent".to_owned()),
                cancels_on_reject: true,
            },
        );
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;

        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains("sublight-test-no-such-agent"), "{message}");
            assert_eq!(
                actions,
                [ChatGPTSubscriptionErrorActionKind::OpenUrl {
                    url: INSTALL_GUIDE_URL.to_owned()
                }]
            );
        });
    });
}

#[test]
fn an_agent_that_crashes_mid_turn_ends_the_turn_and_the_next_prompt_starts_a_new_one() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        // The fifth update announces the shell call.
        let pane = Pane::new(&mut app, &["--crash-after", "5"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let crashed_pid = pane.wait_for_agent_pid(&app).await;

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;
        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(!message.is_empty());
            assert_eq!(actions, []);
            assert!(transcript(ctx, id).contains(&"agent: mcpServers: []".to_owned()));
        });
        wait_until(&app, "the session is let go", |_| {
            pane.agent_pid(&app).is_none()
        })
        .await;

        pane.use_agent(&mut app, &[]);
        pane.prompt(&mut app, id, "try again");
        wait_until(&app, "the new session answers", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        assert_ne!(pane.agent_pid(&app), Some(crashed_pid));
    });
}

#[test]
fn no_request_reaches_the_server_while_offline() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);

        pane.controller.update(&mut app, |controller, ctx| {
            let id = controller.start_new_conversation_for_request(ctx).id();
            let task_id = BlocklistAIHistoryModel::as_ref(ctx)
                .conversation(&id)
                .unwrap()
                .get_root_task_id()
                .clone();
            let scope = ResolvedTeamScope::from_scope(&controller.team_context(ctx));
            let request = RequestInput::for_task(
                Vec::new(),
                task_id,
                &controller.active_session,
                None,
                id,
                controller.terminal_surface_id,
                &scope,
                ctx,
            );

            let sent =
                controller.send_request_input(request, None, RecoveryBudget::fresh(), false, ctx);

            assert!(sent.is_err());
            assert!(!controller.has_active_stream_for_conversation(id, ctx));
            assert_eq!(
                BlocklistAIHistoryModel::as_ref(ctx)
                    .conversation(&id)
                    .unwrap()
                    .exchange_count(),
                0
            );
        });
        assert_eq!(pane.emitted(), []);
    });
}

#[test]
fn enter_allows_once_and_ctrl_c_rejects_from_the_prompt_at_the_end_of_the_conversation() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let pid = pane.wait_for_agent_pid(&app).await;

        let prompt = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        app.read(|ctx| {
            let (_, shown_in) = pane.current_request(ctx, id).unwrap();
            assert_eq!(Some(shown_in), latest_exchange(ctx, id));
            assert_eq!(status(ctx, id), blocked_on("echo probe"));
        });
        pane.press(&mut app, &prompt, "enter");
        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::InProgress);
            assert!(pane.shown_prompts(ctx).is_empty());
        });

        let prompt = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        app.read(|ctx| {
            let (_, shown_in) = pane.current_request(ctx, id).unwrap();
            assert_eq!(Some(shown_in), latest_exchange(ctx, id));
            assert_eq!(status(ctx, id), blocked_on("notes.txt"));
        });
        pane.press(&mut app, &prompt, "ctrl-c");
        app.read(|ctx| assert!(pane.shown_prompts(ctx).is_empty()));

        // The agent is told to cancel rather than sent the rejection, and ends the turn as it
        // would on a rejection.
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_2: cancelled".to_owned()),
                "{transcript:#?}"
            );
            assert!(!transcript.contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert!(pane.shown_prompts(ctx).is_empty());
            assert!(
                !pane.ran_in_pane(ctx, "echo probe"),
                "the agent runs what it was allowed to, not the pane"
            );
        });
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

#[test]
fn a_number_key_or_a_click_answers_with_the_option_it_picks() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        let prompt = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        pane.press(&mut app, &prompt, "2");
        let prompt = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        pane.click_option(&mut app, &prompt, 0);

        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: always".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_2: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(!pane.ran_in_pane(ctx, "echo probe"));
        });
    });
}

#[test]
fn a_second_request_waits_until_the_first_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission", "--concurrent-asks"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        let first = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        wait_until(&app, "the second request arrives", |ctx| {
            pane.waiting_requests(ctx, id) == 2
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                pane.shown_prompts(ctx).len(),
                1,
                "one request is asked at a time"
            );
            assert_eq!(status(ctx, id), blocked_on("echo probe"));
        });

        pane.press(&mut app, &first, "1");
        app.read(|ctx| assert!(status(ctx, id).is_blocked(), "still waiting on the user"));
        let second = pane
            .wait_for_prompt(&app, id, is_command("echo second"))
            .await;
        pane.press(&mut app, &second, "2");
        let edit = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        pane.press(&mut app, &edit, "1");

        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_5: always".to_owned()),
                "{transcript:#?}"
            );
        });
    });
}

#[test]
fn stopping_the_turn_while_a_permission_request_waits_answers_it_cancelled() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        pane.wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.press_stop(&mut app);

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the prompt goes away", |ctx| {
            pane.shown_prompts(ctx).is_empty()
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: cancelled".to_owned()),
                "{transcript:#?}"
            );
            assert!(!transcript.contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert_eq!(pane.current_request(ctx, id), None);
            assert!(!pane.ran_in_pane(ctx, "echo probe"));
        });
        assert!(
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        );
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

#[test]
fn ctrl_c_in_the_input_stops_a_turn_waiting_on_a_permission_request() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        pane.wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        let pid = pane.wait_for_agent_pid(&app).await;
        app.read(|ctx| assert_eq!(status(ctx, id), blocked_on("echo probe")));

        pane.press_ctrl_c_in_input(&mut app);

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: cancelled".to_owned()),
                "{transcript:#?}"
            );
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert_eq!(pane.current_request(ctx, id), None);
        });
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

/// A pane whose agent asks to run `echo cleanup` once told to cancel, waiting for the answer
/// with `wait`, and the conversation it is working on when Stop is pressed.
async fn stop_an_agent_that_asks_on_cancel(
    app: &mut App,
    wire: &WireLog,
    wait: &str,
) -> (Pane, AIConversationId, u32) {
    let pane = Pane::new(
        app,
        &[
            "--delay-ms",
            "500",
            "--ask-on-cancel",
            wait,
            "--log",
            &wire.flag(),
        ],
    );
    let id = pane.prompt_new_conversation(app, PROMPT);
    let pid = pane.wait_for_agent_pid(app).await;
    wait_until(app, "the agent starts answering", |ctx| {
        transcript(ctx, id)
            .iter()
            .any(|line| line.starts_with("agent: Working on:"))
    })
    .await;
    pane.press_stop(app);
    (pane, id, pid)
}

#[test]
fn refusing_a_request_the_agent_asks_after_stop_ends_the_turn_through_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let (pane, id, pid) = stop_an_agent_that_asks_on_cancel(&mut app, &wire, "wait").await;

        let prompt = pane
            .wait_for_prompt(&app, id, is_command("echo cleanup"))
            .await;
        pane.press(&mut app, &prompt, "ctrl-c");
        wait_until(&app, "the turn ends", |ctx| {
            !is_turn_running(&status(ctx, id))
        })
        .await;

        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::Cancelled);
            assert!(failure_card(ctx, id).is_none());
            assert!(pane.shown_prompts(ctx).is_empty());
        });
        assert_eq!(
            wire.permission_answer("call_6"),
            Some(serde_json::json!({"outcome": "cancelled"}))
        );
        assert!(
            is_running(pid),
            "the agent answered its cancel rather than being killed"
        );
    });
}

#[test]
fn a_request_the_agent_asks_after_stop_is_withdrawn_when_the_turn_ends() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let (pane, id, pid) = stop_an_agent_that_asks_on_cancel(&mut app, &wire, "nowait").await;

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the late request is answered", |_| {
            wire.permission_answer("call_6").is_some()
        })
        .await;
        wait_until(&app, "the late request is withdrawn", |ctx| {
            pane.current_request(ctx, id).is_none() && pane.shown_prompts(ctx).is_empty()
        })
        .await;

        assert_eq!(
            wire.permission_answer("call_6"),
            Some(serde_json::json!({"outcome": "cancelled"}))
        );
        app.read(|ctx| assert_eq!(status(ctx, id), ConversationStatus::Cancelled));
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

/// The note the conversation's latest prompt was shown with, if any.
fn notes(ctx: &AppContext, id: AIConversationId) -> Vec<String> {
    let prefix = format!("agent: Note from {}:", warp_core::brand::PRODUCT_NAME);
    transcript(ctx, id)
        .into_iter()
        .filter(|line| line.starts_with(&prefix))
        .collect()
}

fn position(lines: &[String], wanted: impl Fn(&str) -> bool) -> usize {
    lines
        .iter()
        .position(|line| wanted(line))
        .unwrap_or_else(|| panic!("not found in {lines:#?}"))
}

#[test]
fn a_finished_turn_links_the_conversation_to_its_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        let link = pane.wait_for_link(&app, id, &sessions).await;

        assert!(link.session_id.starts_with("ses_new_"), "{link:?}");
        assert_eq!(link.agent, AgentKind::OPENCODE);
        assert_eq!(link.cwd, std::env::temp_dir());
        app.read(|ctx| assert_eq!(notes(ctx, id), Vec::<String>::new()));
    });
}

#[test]
fn a_new_agent_process_for_the_conversation_resumes_its_session_quietly() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let link = pane.wait_for_link(&app, id, &sessions).await;
        let first_pid = pane.wait_for_agent_pid(&app).await;
        pane.serve_another_conversation(&mut app, id).await;
        wait_for_exit(&app, first_pid).await;

        pane.follow_up(&mut app, id, "and then").await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&format!("agent: Resumed {}", link.session_id)),
                "{transcript:#?}"
            );
            assert_eq!(notes(ctx, id), Vec::<String>::new());
        });
        let relinked = pane.wait_for_link(&app, id, &sessions).await;
        assert_eq!(relinked.session_id, link.session_id);
    });
}

#[test]
fn a_session_updated_outside_the_app_is_resumed_with_a_note() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let link = pane.wait_for_link(&app, id, &sessions).await;
        pane.serve_another_conversation(&mut app, id).await;
        sessions.touch(&link.session_id);

        pane.follow_up(&mut app, id, "and then").await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            let [note] = notes(ctx, id).try_into().expect("one note");
            assert!(note.contains("updated outside"), "{note}");
            let follow_up = position(&transcript, |line| line == "user: and then");
            let noted = position(&transcript, |line| line == note);
            let resumed = position(&transcript, |line| line.starts_with("agent: Resumed"));
            assert!(follow_up < noted && noted < resumed, "{transcript:#?}");
        });
    });
}

#[test]
fn a_session_left_mid_turn_is_resumed_without_a_note() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(
            &mut app,
            &["--sessions", &sessions.flag(), "--delay-ms", "100"],
        );
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let link = pane.wait_for_link(&app, id, &sessions).await;
        pane.prompt(&mut app, id, "a long one");
        wait_until(&app, "the agent works on the second turn", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line == "agent: Working on: a long one")
        })
        .await;

        // The pane moves on mid-turn: the turn is cancelled, which updates the session.
        pane.serve_another_conversation(&mut app, id).await;
        assert_ne!(sessions.updated_at(&link.session_id), link.updated_at);
        pane.follow_up(&mut app, id, "and then").await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&format!("agent: Resumed {}", link.session_id)),
                "{transcript:#?}"
            );
            assert_eq!(notes(ctx, id), Vec::<String>::new());
        });
    });
}

#[test]
fn a_session_the_agent_no_longer_has_is_replaced_with_a_note_and_relinked() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let link = pane.wait_for_link(&app, id, &sessions).await;
        pane.serve_another_conversation(&mut app, id).await;
        sessions.remove(&link.session_id);

        pane.follow_up(&mut app, id, "and then").await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            let [note] = notes(ctx, id).try_into().expect("one note");
            assert!(note.contains("started a new session"), "{note}");
            assert!(
                !transcript
                    .iter()
                    .any(|line| line.starts_with("agent: Resumed")),
                "{transcript:#?}"
            );
        });
        let relinked = pane.wait_for_link(&app, id, &sessions).await;
        assert_ne!(relinked.session_id, link.session_id);
    });
}

#[test]
fn a_conversation_is_never_offered_another_conversations_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        let first_link = pane.wait_for_link(&app, first, &sessions).await;

        let second_wire = WireLog::new();
        pane.use_agent(
            &mut app,
            &["--sessions", &sessions.flag(), "--log", &second_wire.flag()],
        );
        let second = pane.prompt_new_conversation(&mut app, "something else");
        let second_link = pane.wait_for_link(&app, second, &sessions).await;

        assert_ne!(second_link.session_id, first_link.session_id);
        assert!(
            !second_wire
                .methods_received()
                .contains(&"session/resume".to_owned()),
            "{:?}",
            second_wire.methods_received()
        );
        assert_eq!(
            app.read(|ctx| pane.link(ctx, first)),
            Some(first_link),
            "the first conversation keeps its own link"
        );
    });
}

#[test]
fn the_model_chip_lists_the_announced_models_and_a_pick_runs_the_next_turn() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--echo-model", "--log", &wire.flag()]);
        assert!(
            app.read(|ctx| !pane.shows_model_chip(ctx)),
            "nothing is offered before a session announced its models"
        );

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            assert!(pane.shows_model_chip(ctx));
            assert_eq!(pane.current_model(ctx).as_deref(), Some("provider/model-a"));
            let selectors = pane.model_selectors(ctx);
            assert!(!selectors.is_empty());
            for selector in selectors {
                assert_eq!(
                    selector.as_ref(ctx).model_menu_names(ctx),
                    ["provider/Model A", "provider/Model B"]
                );
            }
        });

        pane.pick_model(&mut app, "provider/model-b");
        wait_until(&app, "the agent took the model", |ctx| {
            pane.current_model(ctx).as_deref() == Some("provider/model-b")
                && wire.settings_received() == ["provider/model-b"]
        })
        .await;
        pane.follow_up(&mut app, id, "again").await;

        app.read(|ctx| {
            let turn = turn_of(ctx, id, "again");
            assert!(
                turn.contains(&"agent: model: provider/model-b".to_owned()),
                "{turn:#?}"
            );
        });
    });
}

#[test]
fn a_model_picked_before_a_conversations_first_prompt_runs_its_first_turn() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--echo-model", "--log", &wire.flag()]);
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first conversation is answered", |ctx| {
            status(ctx, first) == ConversationStatus::Success
        })
        .await;

        let second = pane.open_new_conversation(&mut app);
        app.read(|ctx| {
            let chip = pane.model_chip(ctx).expect("the latest list is offered");
            assert_eq!(chip.current, None, "the agent's default applies");
            assert_eq!(chip.values.len(), 2);
        });
        pane.pick_model(&mut app, "provider/model-b");
        assert_eq!(
            app.read(|ctx| pane.current_model(ctx)).as_deref(),
            Some("provider/model-b")
        );
        assert_eq!(wire.settings_received(), Vec::<String>::new());

        pane.prompt(&mut app, second, "first of the second");
        wait_until(&app, "the second conversation is answered", |ctx| {
            status(ctx, second) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            let turn = turn_of(ctx, second, "first of the second");
            assert!(
                turn.contains(&"agent: model: provider/model-b".to_owned()),
                "{turn:#?}"
            );
            assert_eq!(
                pane.model_chip_of(ctx, first)
                    .and_then(|chip| chip.current)
                    .map(|value| value.value)
                    .as_deref(),
                Some("provider/model-a"),
                "the first conversation keeps its own model"
            );
        });
        assert_eq!(wire.settings_received(), ["provider/model-b"]);
    });
}

#[test]
fn a_choice_settled_by_a_replaced_session_goes_to_the_conversations_next_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--echo-model", "--log", &wire.flag()]);
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first conversation is answered", |ctx| {
            status(ctx, first) == ConversationStatus::Success
        })
        .await;
        let second = pane.open_new_conversation(&mut app);
        pane.pick_model(&mut app, "provider/model-b");
        pane.prompt(&mut app, second, "first of the second");
        let replaced = pane.controller.read(&app, |controller, _| {
            controller.local_agent.binding.as_ref().unwrap().generation
        });

        // The pane moves on before the session's report of the choice is handled.
        pane.prompt(&mut app, first, "back to the first");
        pane.controller.update(&mut app, |controller, ctx| {
            controller.on_local_agent_event(
                replaced,
                second,
                LocalAgentEvent::ChoiceSettled {
                    choice: fake_model("provider/model-b"),
                    outcome: ChoiceOutcome::Applied,
                },
                ctx,
            );
        });

        app.read(|ctx| {
            assert_eq!(
                pane.model_chip_of(ctx, second)
                    .and_then(|chip| chip.current)
                    .map(|value| value.value)
                    .as_deref(),
                Some("provider/model-b")
            );
        });
        wait_until(&app, "the first conversation is answered again", |ctx| {
            status(ctx, first) == ConversationStatus::Success
        })
        .await;
        pane.prompt(&mut app, second, "again");
        wait_until(&app, "the second conversation is answered", |ctx| {
            status(ctx, second) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            let turn = turn_of(ctx, second, "again");
            assert!(
                turn.contains(&"agent: model: provider/model-b".to_owned()),
                "{turn:#?}"
            );
        });
        assert_eq!(wire.settings_received(), ["provider/model-b"]);
    });
}

#[test]
fn a_model_the_agent_switches_to_on_its_own_shows_in_the_chip() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--switch-model", "provider/model-b"]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the chip shows the agent's new model", |ctx| {
            status(ctx, id) == ConversationStatus::Success
                && pane.current_model(ctx).as_deref() == Some("provider/model-b")
        })
        .await;
    });
}

#[test]
fn an_agent_that_offers_no_model_leaves_the_chip_out() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--no-model-option"]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| assert!(!pane.shows_model_chip(ctx)));
    });
}

#[test]
fn a_resumed_session_shows_the_model_the_agent_kept_without_it_being_sent_again() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--echo-model",
                "--sessions",
                &sessions.flag(),
                "--log",
                &wire.flag(),
            ],
        );
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let link = pane.wait_for_link(&app, id, &sessions).await;
        pane.pick_model(&mut app, "provider/model-b");
        // A choice whose outcome the pane has not heard when it moves on is sent to the
        // conversation's next session again.
        wait_until(&app, "the agent took the model", |ctx| {
            pane.current_model(ctx).as_deref() == Some("provider/model-b")
                && wire.settings_received() == ["provider/model-b"]
                && !pane.has_unsettled_choice(ctx, id)
        })
        .await;

        pane.serve_another_conversation(&mut app, id).await;
        app.read(|ctx| {
            assert_eq!(
                pane.current_model(ctx).as_deref(),
                Some("provider/model-a"),
                "the other conversation's new session starts at the agent's default"
            );
        });
        // Changed in the agent's own interface while no process of the app had the session.
        sessions.set_model(&link.session_id, "provider/model-a");
        pane.follow_up(&mut app, id, "again").await;

        app.read(|ctx| {
            assert_eq!(pane.current_model(ctx).as_deref(), Some("provider/model-a"));
            let turn = turn_of(ctx, id, "again");
            assert!(
                turn.contains(&"agent: model: provider/model-a".to_owned()),
                "{turn:#?}"
            );
        });
        assert_eq!(wire.settings_received(), ["provider/model-b"]);
    });
}

/// The `mcpServers` each session of the conversation was opened with, as the fake agent echoes
/// them.
fn mcp_servers_received(ctx: &AppContext, id: AIConversationId) -> Vec<serde_json::Value> {
    transcript(ctx, id)
        .iter()
        .filter_map(|line| line.strip_prefix("agent: mcpServers: "))
        .map(|servers| serde_json::from_str(servers).unwrap())
        .collect()
}

fn app_mcp_config() -> serde_json::Value {
    serde_json::json!({
        "files": {"command": "files-server", "args": ["--root", "."], "env": {"FILES_TOKEN": "t"}},
        "search": {"url": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer s"}},
        "hosted": {"url": "https://app.warp.dev/mcp"}
    })
}

fn files_server() -> serde_json::Value {
    serde_json::json!({
        "name": "files", "command": "files-server", "args": ["--root", "."],
        "env": [{"name": "FILES_TOKEN", "value": "t"}]
    })
}

#[test]
fn the_mcp_servers_the_app_runs_open_and_reopen_the_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(&mut app, &["--sessions", &sessions.flag()]);
        pane.use_mcp_servers(&mut app, app_mcp_config());
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        pane.wait_for_link(&app, id, &sessions).await;
        pane.serve_another_conversation(&mut app, id).await;

        pane.follow_up(&mut app, id, "and then").await;

        let search = serde_json::json!({
            "type": "http", "name": "search", "url": "https://mcp.example.com/mcp",
            "headers": [{"name": "Authorization", "value": "Bearer s"}]
        });
        let handed = serde_json::json!([files_server(), search]);
        app.read(|ctx| {
            assert_eq!(
                mcp_servers_received(ctx, id),
                [handed.clone(), handed],
                "the new session and the resumed one"
            );
        });
    });
}

#[test]
fn an_agent_that_takes_no_http_servers_is_handed_the_command_servers_only() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--no-http-mcp"]);
        pane.use_mcp_servers(&mut app, app_mcp_config());

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            assert_eq!(
                mcp_servers_received(ctx, id),
                [serde_json::json!([files_server()])]
            );
        });
    });
}

#[test]
fn detached_slash_command_parser_matches_only_detached_commands() {
    for (input, expected) in [
        ("/init", Some("/init")),
        ("/review", Some("/review")),
        ("/review HEAD", Some("/review")),
        ("  /review", Some("/review")),
        ("\t/review\tfoo", Some("/review")),
        ("/review\nfoo", Some("/review")),
        ("/goal", Some("/goal")),
        ("/goal ship the fix", Some("/goal")),
        ("/automation", Some("/automation")),
        ("/automation list", Some("/automation")),
        ("/compact", None),
        ("/compact focus on tests", None),
        ("/init/foo", None),
        ("/usr/bin/env", None),
        ("/review-notes", None),
        ("/REVIEW", None),
        ("please run /review", None),
        ("", None),
        ("   ", None),
    ] {
        assert_eq!(
            detached_slash_command(input),
            expected,
            "unexpected match for {input:?}"
        );
    }
}

#[test]
fn detached_slash_commands_fail_with_a_card_without_starting_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--log", &wire.flag()]);

        for (query, command) in [
            ("/init", "/init"),
            ("/review", "/review"),
            ("  /review HEAD", "/review"),
            ("/goal fix flaky tests", "/goal"),
            ("/automation list", "/automation"),
        ] {
            let id = pane.prompt_new_conversation(&mut app, query);

            app.read(|ctx| {
                assert_eq!(status(ctx, id), ConversationStatus::Error);
                assert_eq!(transcript(ctx, id), [format!("user: {query}")]);
                let (title, message, actions) =
                    failure_card(ctx, id).expect("the turn ends with a card");
                assert_eq!(title, "Slash command not supported");
                assert!(message.contains(command), "{message}");
                assert!(message.contains(PRODUCT_NAME), "{message}");
                assert!(actions.is_empty());
            });
            assert_eq!(pane.agent_pid(&app), None);
        }
        assert!(wire.methods_received().is_empty());
        wait_until(&app, "the rejected turns announce finished output", |_| {
            pane.emitted()
                .iter()
                .filter(|event| matches!(event, Emitted::FinishedReceivingOutput(_)))
                .count()
                == 5
        })
        .await;
    });
}

#[test]
fn a_detached_slash_command_follow_up_shows_a_card_without_reaching_or_restarting_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--log", &wire.flag()]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let pid = pane.agent_pid(&app).expect("the agent is running");

        pane.prompt(&mut app, id, "/review HEAD");

        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::Error);
            let (_, message, _) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains("/review"), "{message}");
            assert!(transcript(ctx, id).contains(&"user: /review HEAD".to_owned()));
        });
        assert_eq!(
            pane.agent_pid(&app),
            Some(pid),
            "the idle agent stays alive"
        );
        assert_eq!(wire.times_prompted("/review"), 0);

        pane.follow_up(&mut app, id, "review my uncommitted diff")
            .await;
        assert_eq!(pane.agent_pid(&app), Some(pid));
        assert_eq!(wire.times_prompted("review my uncommitted diff"), 1);
        assert_eq!(wire.times_prompted("/review"), 0);
    });
}

#[test]
fn compact_and_path_like_prompts_still_reach_the_local_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--log", &wire.flag()]);

        for query in ["/compact", "/init/foo", "/usr/bin/env"] {
            let id = pane.prompt_new_conversation(&mut app, query);
            wait_until(&app, "the prompt is answered", |ctx| {
                status(ctx, id) == ConversationStatus::Success
            })
            .await;
            app.read(|ctx| assert!(failure_card(ctx, id).is_none()));
            assert_eq!(
                wire.times_prompted(query),
                1,
                "{query:?} should reach agent"
            );
        }
    });
}

#[test]
fn a_detached_slash_command_mid_turn_cancels_cleanly_without_sending_the_command() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(&mut app, &["--delay-ms", "100", "--log", &wire.flag()]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let pid = pane.wait_for_agent_pid(&app).await;
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;

        pane.prompt(&mut app, id, "/init");

        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::Error);
            let (_, message, _) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains("/init"), "{message}");
        });
        wait_for_exit(&app, pid).await;
        assert_eq!(wire.times_prompted("/init"), 0);
        assert!(wire.cancel_received().is_some());
    });
}

#[test]
fn unsolicited_updates_between_turns_appear_in_the_agent_panel_and_settle_to_success() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let sessions = AgentSessions::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--unsolicited-after-ms",
                "1000",
                "--sessions",
                &sessions.flag(),
            ],
        );

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn finishes", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let exchanges_after_first_turn = app.read(|ctx| {
            BlocklistAIHistoryModel::as_ref(ctx)
                .conversation(&id)
                .unwrap()
                .root_task_exchanges()
                .count()
        });
        wait_until(&app, "the unsolicited turn settles to success", |ctx| {
            status(ctx, id) == ConversationStatus::Success
                && transcript(ctx, id)
                    .iter()
                    .any(|line| line == "agent: Subagent result: child-18")
        })
        .await;
        app.read(|ctx| {
            let exchanges = BlocklistAIHistoryModel::as_ref(ctx)
                .conversation(&id)
                .unwrap()
                .root_task_exchanges()
                .count();
            assert!(
                exchanges > exchanges_after_first_turn,
                "unsolicited updates opened a new exchange after the first turn"
            );
        });
        // The settled unsolicited turn also refreshes the session's recorded updatedAt.
        pane.wait_for_link(&app, id, &sessions).await;
    });
}

#[test]
fn pressing_stop_during_unsolicited_updates_cancels_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--unsolicited-after-ms",
                "1000",
                "--unsolicited-stream-ms",
                "150",
                "--log",
                &wire.flag(),
            ],
        );

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn finishes", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        wait_until(&app, "unsolicited output starts streaming", |ctx| {
            status(ctx, id) == ConversationStatus::InProgress
                && transcript(ctx, id)
                    .iter()
                    .any(|line| line.starts_with("agent: Subagent result: child-18"))
        })
        .await;

        pane.press_stop(&mut app);
        wait_until(&app, "the unsolicited run is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        assert!(wire.cancel_received().is_some());
    });
}

#[test]
fn a_follow_up_during_unsolicited_updates_preserves_them_and_runs_the_next_turn() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(
            &mut app,
            &[
                "--unsolicited-after-ms",
                "1000",
                "--unsolicited-stream-ms",
                "150",
            ],
        );

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn finishes", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        wait_until(&app, "unsolicited output is active", |ctx| {
            status(ctx, id) == ConversationStatus::InProgress
                && transcript(ctx, id)
                    .iter()
                    .any(|line| line.starts_with("agent: Subagent result: child-18"))
        })
        .await;

        pane.follow_up(&mut app, id, "summarize that").await;
        app.read(|ctx| {
            let lines = transcript(ctx, id);
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with("agent: Subagent result: child-18")),
                "{lines:#?}"
            );
            assert!(
                lines.contains(&"user: summarize that".to_owned()),
                "{lines:#?}"
            );
        });
    });
}

#[test]
fn releasing_the_agent_during_unsolicited_updates_cancels_and_stops_cleanly() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &[
                "--unsolicited-after-ms",
                "1000",
                "--unsolicited-stream-ms",
                "150",
                "--log",
                &wire.flag(),
            ],
        );

        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn finishes", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        wait_until(&app, "unsolicited output is active", |ctx| {
            status(ctx, id) == ConversationStatus::InProgress
                && transcript(ctx, id)
                    .iter()
                    .any(|line| line.starts_with("agent: Subagent result: child-18"))
        })
        .await;

        pane.use_agent(&mut app, &[]);
        pane.serve_another_conversation(&mut app, id).await;
        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::Cancelled);
        });
        assert!(wire.cancel_received().is_some());
    });
}
