use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use ai::api_keys::{CustomEndpointParams, CustomEndpointSchema};
use base64::Engine as _;
use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::clipboard::{ClipboardContent, ImageData};
use warpui::{App, ViewHandle};

use super::test_util::move_to_an_undrawn_window;
use super::*;
use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::{
    AIConversation, AIConversationId, ConversationDriver, ConversationStatus,
};
use crate::ai::agent::{AIAgentExchange, AIAgentExchangeId, AIAgentOutputStatus};
use crate::ai::agent_sdk::driver::harness::acp::local::options::SessionOptions;
use crate::ai::blocklist::agent_view::{AgentInputFooter, AgentMessageBar, AgentViewEntryOrigin};
use crate::ai::blocklist::hooks::test_utils::{let_background_work_settle, settle};
use crate::ai::blocklist::{
    BlocklistAIHistoryModel, InputConfig, InputType, PendingAttachment, PendingFile,
};
use crate::ai::custom_endpoints;
use crate::ai::llms::LLMId;
use crate::ai::native_harness::engine::override_engine_setting;
use crate::editor::Event as EditorEvent;
use crate::menu::MenuItemFields;
use crate::settings::import::model::ImportedConfigModel;
use crate::terminal::cli_agent_sessions::{
    CLIAgentInputEntrypoint, CLIAgentInputState, CLIAgentSession, CLIAgentSessionContext,
    CLIAgentSessionStatus,
};
use crate::terminal::universal_developer_input::UniversalDeveloperInputButtonBar;
use crate::terminal::view::AskAISource;
use crate::terminal::view::init::{CAN_ATTACH_FILE_KEY, CAN_RESUME_CONVERSATION_KEY};
use crate::terminal::{CLIAgent, TerminalView};
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};
use crate::workspace::{ToastStack, ToastStackEvent};

/// A token the harness gives the conversations it answers.
const HARNESS_TOKEN: &str = "native-harness:4a3c2e0d-1b9f-4c8e-8f6a-0d2c1b3a4e5f";

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

/// An app whose new agent conversations the external agent answers, and a pane in it.
fn external_agent_pane(app: &mut App) -> ViewHandle<TerminalView> {
    initialize_app_for_terminal_view(app);
    set_engine(app, AgentEngine::ExternalAgent);
    add_window_with_terminal(app, None)
}

fn menu_item(label: &str, action: WorkspaceAction) -> MenuItem<WorkspaceAction> {
    MenuItemFields::new(label)
        .with_on_select_action(action)
        .into_item()
}

fn labels<A: Action + Clone>(items: &[MenuItem<A>]) -> Vec<String> {
    items
        .iter()
        .map(|item| match item {
            MenuItem::Item(fields) => fields.label().to_owned(),
            MenuItem::Separator => "---".to_owned(),
            MenuItem::ItemsRow { .. } | MenuItem::Submenu { .. } | MenuItem::Header { .. } => {
                "other".to_owned()
            }
        })
        .collect()
}

#[test]
fn nothing_is_hidden_when_online() {
    let _online = override_offline(false);
    assert!(!hides_settings_section(SettingsSection::Account));
    assert_eq!(
        visible_settings_section(SettingsSection::Account),
        SettingsSection::Account
    );
    assert!(is_binding_allowed("workspace:log_out"));
    assert!(!hides_toggle_setting("Enable settings sync"));

    let mut items = vec![
        menu_item("Log out", WorkspaceAction::LogOut),
        MenuItem::Separator,
    ];
    strip_hidden_user_menu_items(&mut items);
    assert_eq!(labels(&items), ["Log out", "---"]);
}

#[test]
fn hidden_settings_sections_fall_back_offline() {
    let _offline = override_offline(true);
    assert!(hides_settings_section(SettingsSection::Account));
    assert!(hides_settings_section(SettingsSection::BillingAndUsage));
    assert!(!hides_settings_section(SettingsSection::AgentMCPServers));
    assert_eq!(
        visible_settings_section(SettingsSection::Teams),
        FALLBACK_SETTINGS_SECTION
    );
    assert_eq!(
        visible_settings_section(SettingsSection::Privacy),
        SettingsSection::Privacy
    );
}

#[test]
fn fallback_section_is_never_hidden() {
    assert!(!HIDDEN_SETTINGS_SECTIONS.contains(&FALLBACK_SETTINGS_SECTION));
}

#[test]
fn bindings_and_toggles_are_filtered_offline() {
    let _offline = override_offline(true);
    assert!(!is_binding_allowed("workspace:log_out"));
    assert!(!is_binding_allowed("workspace:search_drive"));
    assert!(is_binding_allowed("workspace:show_settings"));
    assert!(hides_toggle_setting("Enable settings sync"));
    assert!(!hides_toggle_setting("Enable Zen Mode"));
    assert!(!hides_toggle_setting("Disable settings sync"));
}

#[test]
fn agent_entry_points_stay_available_offline() {
    let _offline = override_offline(true);
    for binding in [
        "workspace:toggle_ai_assistant",
        "workspace:toggle_conversation_list_view",
        "workspace:left_panel_agent_conversations",
        "workspace:new_agent_tab",
        "workspace:open_mcp_servers",
        // Opens the models page, which stands in for the agent page offline.
        "workspace:show_ai_settings_page",
    ] {
        assert!(
            is_binding_allowed(binding),
            "{binding} should stay available"
        );
    }
    assert!(!hides_toggle_setting("Enable AI"));
    assert!(!hides_toggle_setting(
        "Enable conversation history in tools panel"
    ));
}

#[test]
fn agent_bindings_and_toggles_without_effect_are_hidden_offline() {
    let _offline = override_offline(true);
    for binding in [
        "input:toggle_natural_language_command_search",
        "terminal:cycle_next_orchestration_child_agent",
        "terminal:cycle_previous_orchestration_child_agent",
        "terminal:toggle_hide_cli_responses",
    ] {
        assert!(!is_binding_allowed(binding), "{binding} should be hidden");
    }
    assert!(hides_toggle_setting(
        "Enable include agent-executed commands in history"
    ));
}

#[test]
fn toggles_are_hidden_by_their_full_enable_description_offline() {
    let descriptions = [
        "Show Agent changelog in new agent conversation view",
        "Allow auto-approve to bypass command denylist",
    ];
    {
        let _online = override_offline(false);
        assert!(descriptions.iter().all(|d| !hides_toggle_setting(d)));
    }
    let _offline = override_offline(true);
    assert!(descriptions.iter().all(|d| hides_toggle_setting(d)));
    assert!(!hides_toggle_setting("Show agent tips"));
    assert!(!hides_toggle_setting("Hide \"Use Agent\" footer"));
}

/// The footer's offer on commands the user started shows only where the harness answers, and so
/// does its toggle, which turns the offer back on after "Don't show again".
#[test]
fn the_use_agent_footer_toggle_is_hidden_offline_only_under_the_external_agent() {
    const TOGGLE: &str = "Show \"Use Agent\" footer";
    let _offline = override_offline(true);
    {
        let _engine = override_engine_setting(AgentEngine::DirectModel);
        assert!(!hides_toggle_setting(TOGGLE));
    }
    let _engine = override_engine_setting(AgentEngine::ExternalAgent);
    assert!(hides_toggle_setting(TOGGLE));
}

#[test]
fn dead_slash_commands_are_hidden_offline() {
    let _engine = override_engine_setting(AgentEngine::ExternalAgent);
    let hidden = [
        commands::MODEL.name,
        commands::INVOKE_SKILL.name,
        commands::FORK.name,
        commands::USAGE.name,
        commands::COMPACT_AND.name,
        commands::PLAN.name,
        commands::ADD_MCP.name,
        commands::OPEN_PROJECT_RULES.name,
    ];
    let working = [
        commands::AGENT.name,
        commands::CONVERSATIONS.name,
        commands::OPEN_MCP_SERVERS.name,
        commands::COMPACT.name,
    ];
    {
        let _online = override_offline(false);
        assert!(hidden.iter().all(|name| !hides_slash_command(name)));
    }
    let _offline = override_offline(true);
    assert!(hidden.iter().all(|name| hides_slash_command(name)));
    assert!(working.iter().all(|name| !hides_slash_command(name)));
}

#[test]
fn compact_is_hidden_offline_only_under_the_direct_engine() {
    for (offline, engine, hidden) in [
        (false, AgentEngine::DirectModel, false),
        (false, AgentEngine::ExternalAgent, false),
        (true, AgentEngine::DirectModel, true),
        (true, AgentEngine::ExternalAgent, false),
    ] {
        let _offline = override_offline(offline);
        let _engine = override_engine_setting(engine);
        assert_eq!(
            hides_slash_command(commands::COMPACT.name),
            hidden,
            "offline {offline}, {engine:?}"
        );
        assert!(!hides_slash_command(commands::AGENT.name));
    }
}

#[test]
fn the_slash_command_gate_follows_the_engine_setting_without_an_app_context() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        for engine in [AgentEngine::ExternalAgent, AgentEngine::DirectModel] {
            set_engine(&mut app, engine);
            assert_eq!(engine_setting(), engine);
            assert_eq!(
                hides_slash_command(commands::COMPACT.name),
                engine == AgentEngine::DirectModel
            );
        }
    });
}

#[test]
fn terminal_menus_drop_agent_context_and_fork_entries_offline() {
    let item = |label: &str, action: TerminalAction| -> MenuItem<TerminalAction> {
        MenuItemFields::new(label)
            .with_on_select_action(action)
            .into_item()
    };
    let menu = move || {
        vec![
            item(
                "Copy",
                TerminalAction::ContextMenu(ContextMenuAction::CopySelectedText),
            ),
            MenuItem::Separator,
            item(
                "Attach as agent context",
                TerminalAction::ContextMenu(ContextMenuAction::AskAI(
                    AskAISource::SelectedTerminalText,
                )),
            ),
            MenuItem::Separator,
            item(
                "AI command search",
                TerminalAction::InputContextMenuItem(InputContextMenuAction::ShowAICommandSearch),
            ),
            item(
                "Paste",
                TerminalAction::InputContextMenuItem(InputContextMenuAction::Paste),
            ),
        ]
    };

    App::test((), move |mut app| async move {
        let pane = external_agent_pane(&mut app);
        let strip = |app: &App| {
            let mut items = menu();
            app.read(|ctx| strip_hidden_terminal_menu_items(&mut items, pane.id(), ctx));
            items
        };
        {
            let _online = override_offline(false);
            assert_eq!(strip(&app).len(), 6);
        }
        let _offline = override_offline(true);
        assert_eq!(labels(&strip(&app)), ["Copy", "---", "Paste"]);
    });
}

#[test]
fn an_ask_entry_shown_offline_does_not_show_its_unregistered_shortcut() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let pane = add_window_with_terminal(&mut app, None);
        let mut menu = vec![
            MenuItemFields::new("Attach as agent context")
                .with_on_select_action(TerminalAction::ContextMenu(ContextMenuAction::AskAI(
                    AskAISource::SelectedBlocks,
                )))
                .with_key_shortcut_label(Some("⌃ ⇧ Space"))
                .into_item(),
        ];
        app.read(|ctx| strip_hidden_terminal_menu_items(&mut menu, pane.id(), ctx));

        assert_eq!(labels(&menu), ["Attach as agent context"]);
        assert_eq!(
            menu[0].fields().expect("an item").key_shortcut_label(),
            None
        );
    });
}

#[test]
fn agent_toolbar_and_at_menu_drop_dead_items_offline() {
    let at_menu = || {
        vec![
            AIContextMenuCategory::RepoFiles,
            AIContextMenuCategory::Commands,
            AIContextMenuCategory::Blocks,
            AIContextMenuCategory::DiffSet,
            AIContextMenuCategory::Conversations,
            AIContextMenuCategory::Skills,
        ]
    };
    // The local agent offers no pane anything here; the model list is shown when it does (see
    // the local agent's controller tests).
    App::test((), move |mut app| async move {
        let pane = external_agent_pane(&mut app).id();
        let hides = |app: &App, item: &AgentToolbarItemKind| {
            app.read(|ctx| hides_agent_toolbar_item(item, pane, ctx))
        };
        let visible_categories = |app: &App| {
            let mut categories = at_menu();
            app.read(|ctx| retain_visible_ai_context_categories(&mut categories, ctx));
            categories
        };
        {
            let _online = override_offline(false);
            assert!(!hides(&app, &AgentToolbarItemKind::ModelSelector));
            assert_eq!(visible_categories(&app), at_menu());
        }

        let _offline = override_offline(true);
        for item in [
            AgentToolbarItemKind::ModelSelector,
            AgentToolbarItemKind::FileAttach,
            AgentToolbarItemKind::ContextWindowUsage,
        ] {
            assert!(hides(&app, &item), "{item:?} should be hidden");
        }
        assert!(!hides(&app, &AgentToolbarItemKind::NLDToggle));
        assert_eq!(
            visible_categories(&app),
            [
                AIContextMenuCategory::RepoFiles,
                AIContextMenuCategory::Commands
            ]
        );
    });
}

/// The conversation a pane shows, in each state the engine decision tells apart.
#[derive(Debug, Clone, Copy)]
enum PaneConversation {
    None,
    Unanswered,
    AnsweredByTheExternalAgent,
    AnsweredByTheHarness,
}

impl PaneConversation {
    fn conversation(self) -> Option<AIConversation> {
        let mut conversation = match self {
            Self::None => return None,
            Self::Unanswered => AIConversation::with_driver(ConversationDriver::Native),
            Self::AnsweredByTheExternalAgent => {
                AIConversation::with_driver(ConversationDriver::ExternalHarness)
            }
            Self::AnsweredByTheHarness => AIConversation::with_driver(ConversationDriver::Native),
        };
        if let Self::AnsweredByTheHarness = self {
            conversation.set_server_conversation_token(HARNESS_TOKEN.to_owned());
        }
        Some(conversation)
    }

    fn show_in(self, app: &mut App, pane: &ViewHandle<TerminalView>) -> Option<AIConversationId> {
        Some(open_in_agent_view(app, pane, self.conversation()?))
    }
}

/// An exchange of the conversation so far; leaving an agent view whose conversation has none
/// deletes the conversation.
fn earlier_exchange() -> AIAgentExchange {
    AIAgentExchange {
        id: AIAgentExchangeId::new(),
        input: vec![],
        output_status: AIAgentOutputStatus::Streaming { output: None },
        added_message_ids: Default::default(),
        start_time: chrono::Local::now(),
        finish_time: None,
        time_to_first_token_ms: None,
        working_directory: None,
        model_id: LLMId::from("model"),
        request_cost: None,
        coding_model_id: LLMId::from("model"),
        cli_agent_model_id: LLMId::from("model"),
        computer_use_model_id: LLMId::from("model"),
        response_initiator: None,
    }
}

/// Opens `conversation` in the pane's agent view, the way selecting it does in a pane the app
/// tracks.
fn open_in_agent_view(
    app: &mut App,
    pane: &ViewHandle<TerminalView>,
    conversation: AIConversation,
) -> AIConversationId {
    let id = conversation.id();
    let surface = pane.id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.restore_conversations(surface, vec![conversation], ctx);
        });
    });
    let (controller, session) = pane.read(app, |view, _| {
        (
            view.agent_view_controller().clone(),
            view.active_session().clone(),
        )
    });
    ActiveAgentViewsModel::handle(&*app).update(app, |views, ctx| {
        views.register_agent_view_controller(&controller, &session, surface, ctx);
    });
    controller.update(app, |controller, ctx| {
        controller
            .try_enter_agent_view(Some(id), AgentViewEntryOrigin::ConversationSelector, ctx)
            .expect("the agent view opens")
    })
}

fn close_agent_view(app: &mut App, pane: &ViewHandle<TerminalView>) {
    pane.update(app, |view, ctx| {
        view.agent_view_controller().update(ctx, |controller, ctx| {
            controller.exit_agent_view_without_confirmation(ctx);
        });
    });
}

/// What each gate the engine decides shows in a pane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Gates {
    takes_text_only: bool,
    ask_in_block_menu: bool,
    blocks_in_at_menu: bool,
    model_chip: bool,
    external_model_menu: bool,
    attach_button: bool,
}

fn gates(app: &App, pane: &ViewHandle<TerminalView>) -> Gates {
    let surface = pane.id();
    app.read(|ctx| {
        let mut menu = vec![
            MenuItemFields::new("Ask")
                .with_on_select_action(TerminalAction::ContextMenu(ContextMenuAction::AskAI(
                    AskAISource::SelectedBlocks,
                )))
                .into_item(),
        ];
        strip_hidden_terminal_menu_items(&mut menu, surface, ctx);
        let mut categories = vec![AIContextMenuCategory::Blocks];
        retain_visible_ai_context_categories(&mut categories, ctx);
        Gates {
            takes_text_only: agent_takes_text_only(Some(surface), ctx),
            ask_in_block_menu: !menu.is_empty(),
            blocks_in_at_menu: !categories.is_empty(),
            model_chip: !hides_agent_toolbar_item(
                &AgentToolbarItemKind::ModelSelector,
                surface,
                ctx,
            ),
            external_model_menu: model_menu(surface, ctx).is_some(),
            attach_button: !hides_agent_toolbar_item(
                &AgentToolbarItemKind::FileAttach,
                surface,
                ctx,
            ),
        }
    })
}

/// Records the pane as the focused one, as focusing it does; the `@` menu asks about it.
fn focus(app: &mut App, pane: &ViewHandle<TerminalView>) {
    let terminal = pane.downgrade();
    FocusedTerminalInfo::handle(&*app).update(app, |info, ctx| {
        info.update(terminal, false, false, ctx);
    });
}

/// The gates of a pane whose next prompt the harness answers.
const HARNESS: Gates = Gates {
    takes_text_only: false,
    ask_in_block_menu: true,
    blocks_in_at_menu: true,
    model_chip: true,
    external_model_menu: false,
    attach_button: true,
};

/// The gates of a pane whose next prompt the harness answers, with no endpoint configured.
const HARNESS_WITHOUT_AN_ENDPOINT: Gates = Gates {
    model_chip: false,
    ..HARNESS
};

/// The gates of a pane whose next prompt the external agent answers in a conversation it offers
/// models for.
const EXTERNAL_AGENT: Gates = Gates {
    takes_text_only: true,
    ask_in_block_menu: false,
    blocks_in_at_menu: false,
    model_chip: true,
    external_model_menu: true,
    attach_button: false,
};

/// The gates of a pane whose next prompt the external agent answers, with no models to offer: its
/// menu is for a conversation.
const EXTERNAL_AGENT_WITHOUT_MODELS: Gates = Gates {
    model_chip: false,
    external_model_menu: false,
    ..EXTERNAL_AGENT
};

/// A pane and the conversation it shows.
type ShownPane = (PaneConversation, ViewHandle<TerminalView>);

fn assert_gates(app: &mut App, expected: [(AgentEngine, &ShownPane, Gates); 8]) {
    for (setting, (conversation, pane), gates_shown) in expected {
        set_engine(app, setting);
        focus(app, pane);
        assert_eq!(
            gates(app, pane),
            gates_shown,
            "{conversation:?} under {setting:?}"
        );
    }
}

#[test]
fn the_gates_a_pane_shows_follow_the_engine_of_its_conversation() {
    use AgentEngine::{DirectModel, ExternalAgent};

    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let [none, unanswered, external, harness] = [
            PaneConversation::None,
            PaneConversation::Unanswered,
            PaneConversation::AnsweredByTheExternalAgent,
            PaneConversation::AnsweredByTheHarness,
        ]
        .map(|conversation| {
            let pane = add_window_with_terminal(&mut app, None);
            conversation.show_in(&mut app, &pane);
            (conversation, pane)
        });
        // An earlier session of the external agent announced its models, which a new conversation
        // it answers lists.
        let announced = SessionOptions::parse(&serde_json::json!([{
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": "provider/model-a",
            "options": [{"value": "provider/model-a", "name": "provider/Model A"}]
        }]))
        .expect("the announcement parses");
        app.update(|ctx| {
            LocalAgentOptions::store(ctx).update(ctx, |store, ctx| {
                store.change(ctx, |state| {
                    state.announce(AIConversationId::new(), announced)
                });
            });
        });

        assert_gates(
            &mut app,
            [
                (DirectModel, &none, HARNESS_WITHOUT_AN_ENDPOINT),
                (DirectModel, &unanswered, HARNESS_WITHOUT_AN_ENDPOINT),
                (DirectModel, &external, EXTERNAL_AGENT),
                (DirectModel, &harness, HARNESS_WITHOUT_AN_ENDPOINT),
                (ExternalAgent, &none, EXTERNAL_AGENT_WITHOUT_MODELS),
                (ExternalAgent, &unanswered, EXTERNAL_AGENT),
                (ExternalAgent, &external, EXTERNAL_AGENT),
                (ExternalAgent, &harness, HARNESS_WITHOUT_AN_ENDPOINT),
            ],
        );

        app.update(|ctx| {
            custom_endpoints::add(
                CustomEndpointParams {
                    name: "Local endpoint".to_owned(),
                    url: "http://localhost:11434/v1".to_owned(),
                    api_key: String::new(),
                    models: vec![(
                        "local-model".to_owned(),
                        None,
                        Some("00000000-0000-4000-8000-0000000010ca".to_owned()),
                    )],
                    schema: CustomEndpointSchema::OpenaiChatCompletions,
                },
                ctx,
            )
        })
        .expect("a local endpoint is saved");
        assert_gates(
            &mut app,
            [
                (DirectModel, &none, HARNESS),
                (DirectModel, &unanswered, HARNESS),
                (DirectModel, &external, EXTERNAL_AGENT),
                (DirectModel, &harness, HARNESS),
                (ExternalAgent, &none, EXTERNAL_AGENT_WITHOUT_MODELS),
                (ExternalAgent, &unanswered, EXTERNAL_AGENT),
                (ExternalAgent, &external, EXTERNAL_AGENT),
                (ExternalAgent, &harness, HARNESS),
            ],
        );
    });
}

/// The terminal's gates for a pane: the block paperclip, the block menu's Ask and the `@` menu's
/// blocks.
fn terminal_gates(app: &mut App, pane: &ViewHandle<TerminalView>) -> (bool, bool, bool) {
    focus(app, pane);
    let gates = gates(app, pane);
    (
        !gates.takes_text_only,
        gates.ask_in_block_menu,
        gates.blocks_in_at_menu,
    )
}

#[test]
fn a_pane_that_left_its_agent_view_follows_the_setting() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let leave = |app: &mut App, answered: PaneConversation| {
            let pane = add_window_with_terminal(app, None);
            let mut conversation = answered.conversation().expect("a conversation");
            conversation.append_root_exchange_for_test(earlier_exchange());
            open_in_agent_view(app, &pane, conversation);
            close_agent_view(app, &pane);
            pane
        };
        let left_external = leave(&mut app, PaneConversation::AnsweredByTheExternalAgent);
        let left_harness = leave(&mut app, PaneConversation::AnsweredByTheHarness);

        set_engine(&mut app, AgentEngine::DirectModel);
        assert_eq!(
            terminal_gates(&mut app, &left_external),
            (true, true, true),
            "the next prompt starts a conversation the harness answers"
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert_eq!(
            terminal_gates(&mut app, &left_harness),
            (false, false, false),
            "the next prompt starts a conversation the external agent answers"
        );
    });
}

/// A pane whose agent view shows a conversation that `answered` and that ended in an error.
fn pane_after_an_error(app: &mut App, answered: PaneConversation) -> ViewHandle<TerminalView> {
    let pane = add_window_with_terminal(app, None);
    let mut conversation = answered.conversation().expect("a conversation");
    conversation.append_root_exchange_for_test(earlier_exchange());
    conversation.set_status_for_test(ConversationStatus::Error);
    open_in_agent_view(app, &pane, conversation);
    pane
}

/// Whether the pane's resume keybinding is live.
fn resume_binding_is_live(app: &App, pane: &ViewHandle<TerminalView>) -> bool {
    pane.read(app, |view, ctx| {
        view.keymap_context(ctx)
            .set
            .contains(CAN_RESUME_CONVERSATION_KEY)
    })
}

#[test]
fn offline_resume_is_offered_for_the_conversations_the_harness_answers() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _resume = FeatureFlag::AIResumeButton.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let harness = pane_after_an_error(&mut app, PaneConversation::AnsweredByTheHarness);
        let external = pane_after_an_error(&mut app, PaneConversation::AnsweredByTheExternalAgent);

        for setting in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, setting);
            assert!(resume_binding_is_live(&app, &harness), "{setting:?}");
            assert!(!resume_binding_is_live(&app, &external), "{setting:?}");
        }
    });
}

/// A pane, with the agent view off, whose active conversation is one that `answered` and that
/// ended in an error.
fn pane_without_the_agent_view_after_an_error(
    app: &mut App,
    answered: PaneConversation,
) -> ViewHandle<TerminalView> {
    let pane = add_window_with_terminal(app, None);
    let mut conversation = answered.conversation().expect("a conversation");
    conversation.append_root_exchange_for_test(earlier_exchange());
    conversation.set_status_for_test(ConversationStatus::Error);
    let id = conversation.id();
    let surface = pane.id();
    BlocklistAIHistoryModel::handle(&*app).update(app, |history, ctx| {
        history.restore_conversations(surface, vec![conversation], ctx);
        history.set_active_conversation_id(id, surface, ctx);
    });
    pane
}

#[test]
fn without_the_agent_view_resume_is_offered_for_a_harness_conversation() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _resume = FeatureFlag::AIResumeButton.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let pane = pane_without_the_agent_view_after_an_error(
            &mut app,
            PaneConversation::AnsweredByTheHarness,
        );

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(
            resume_binding_is_live(&app, &pane),
            "under the direct engine"
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(
            resume_binding_is_live(&app, &pane),
            "under the external agent"
        );
    });
}

#[test]
fn without_the_agent_view_resume_is_not_offered_for_an_external_agent_conversation() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _resume = FeatureFlag::AIResumeButton.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let pane = pane_without_the_agent_view_after_an_error(
            &mut app,
            PaneConversation::AnsweredByTheExternalAgent,
        );

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(
            !resume_binding_is_live(&app, &pane),
            "under the direct engine"
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(
            !resume_binding_is_live(&app, &pane),
            "under the external agent"
        );
    });
}

#[test]
fn the_agent_message_bar_redraws_when_the_engine_setting_changes() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        let pane_window = app.read(|ctx| pane.window_id(ctx));
        let bars = app
            .views_of_type::<AgentMessageBar>(pane_window)
            .expect("the pane's window is open");
        assert_eq!(bars.len(), 1, "the pane has one agent message bar");
        let window = move_to_an_undrawn_window(&mut app, bars[0].id(), pane_window);
        assert!(!app.has_window_invalidations(window));

        set_engine(&mut app, AgentEngine::ExternalAgent);

        assert!(app.has_window_invalidations(window));
    });
}

#[test]
fn online_resume_is_offered_whatever_answered() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let _resume = FeatureFlag::AIResumeButton.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let external = pane_after_an_error(&mut app, PaneConversation::AnsweredByTheExternalAgent);

        assert!(resume_binding_is_live(&app, &external));
    });
}

#[test]
fn online_no_gate_depends_on_the_engine() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app_for_terminal_view(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        PaneConversation::AnsweredByTheExternalAgent.show_in(&mut app, &pane);
        focus(&mut app, &pane);
        for setting in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, setting);
            let gates = gates(&app, &pane);
            assert!(!gates.takes_text_only);
            assert!(gates.ask_in_block_menu);
            assert!(gates.blocks_in_at_menu);
            assert!(gates.model_chip);
            assert!(gates.attach_button);
        }
    });
}

#[test]
fn user_menu_drops_hidden_items_and_stray_separators_offline() {
    let _offline = override_offline(true);
    let mut items = vec![
        menu_item("What's new", WorkspaceAction::ViewLatestChangelog),
        MenuItem::Separator,
        menu_item("Settings", WorkspaceAction::ShowSettings),
        MenuItem::Separator,
        menu_item("Join our Slack community", WorkspaceAction::JoinSlack),
        MenuItem::Separator,
        menu_item("Documentation", WorkspaceAction::ViewUserDocs),
        MenuItem::Separator,
        menu_item("Upgrade", WorkspaceAction::ShowUpgrade),
        menu_item("Log out", WorkspaceAction::LogOut),
    ];
    strip_hidden_user_menu_items(&mut items);
    assert_eq!(labels(&items), ["Settings", "---", "Documentation"]);
}

#[test]
fn nav_items_drop_hidden_sections_and_empty_umbrellas_offline() {
    let _offline = override_offline(true);
    let mut nav_items = vec![
        SettingsNavItem::Page(SettingsSection::Account),
        SettingsNavItem::Umbrella(SettingsUmbrella::new(
            "Agents",
            vec![SettingsSection::WarpAgent, SettingsSection::AgentMCPServers],
        )),
        SettingsNavItem::Umbrella(SettingsUmbrella::new(
            "Cloud platform",
            vec![
                SettingsSection::CloudEnvironments,
                SettingsSection::WarpCloudAgentAPIKeys,
            ],
        )),
        SettingsNavItem::Page(SettingsSection::Appearance),
    ];
    retain_visible_nav_items(&mut nav_items);

    assert_eq!(nav_items.len(), 2);
    let SettingsNavItem::Umbrella(agents) = &nav_items[0] else {
        panic!("expected the Agents umbrella first");
    };
    assert_eq!(
        agents.subpages,
        [
            SettingsSection::AgentModels,
            SettingsSection::AgentMCPServers
        ]
    );
    assert_eq!(agents.subpage_button_states.len(), 2);
    assert!(matches!(
        nav_items[1],
        SettingsNavItem::Page(SettingsSection::Appearance)
    ));
}

fn agents_umbrella() -> Vec<SettingsNavItem> {
    vec![SettingsNavItem::Umbrella(SettingsUmbrella::new(
        "Agents",
        vec![
            SettingsSection::WarpAgent,
            SettingsSection::AgentProfiles,
            SettingsSection::AgentMCPServers,
            SettingsSection::Knowledge,
            SettingsSection::ThirdPartyCLIAgents,
        ],
    ))]
}

fn agents_subpages(nav_items: &[SettingsNavItem]) -> Vec<SettingsSection> {
    let [SettingsNavItem::Umbrella(agents)] = nav_items else {
        panic!("expected only the Agents umbrella");
    };
    agents.subpages.clone()
}

#[test]
fn the_models_page_takes_the_agent_page_place_offline() {
    {
        let _online = override_offline(false);
        let mut nav_items = agents_umbrella();
        retain_visible_nav_items(&mut nav_items);
        assert_eq!(
            agents_subpages(&nav_items),
            agents_subpages(&agents_umbrella())
        );
        assert_eq!(
            visible_settings_section(SettingsSection::WarpAgent),
            SettingsSection::WarpAgent
        );
    }

    let _offline = override_offline(true);
    let mut nav_items = agents_umbrella();
    retain_visible_nav_items(&mut nav_items);
    assert_eq!(
        agents_subpages(&nav_items),
        [
            SettingsSection::AgentModels,
            SettingsSection::AgentProfiles,
            SettingsSection::AgentMCPServers,
            SettingsSection::ThirdPartyCLIAgents,
        ]
    );
    assert_eq!(
        visible_settings_section(SettingsSection::WarpAgent),
        SettingsSection::AgentModels
    );
    assert_eq!(
        visible_settings_section(SettingsSection::AgentModels),
        SettingsSection::AgentModels
    );
    assert_eq!(
        visible_settings_section(SettingsSection::AgentProfiles),
        SettingsSection::AgentProfiles
    );
}

#[test]
fn the_autonomy_links_open_the_profiles_page_offline() {
    {
        let _online = override_offline(false);
        assert_eq!(autonomy_settings_section(), SettingsSection::WarpAgent);
    }

    let _offline = override_offline(true);
    let section = autonomy_settings_section();
    assert_eq!(section, SettingsSection::AgentProfiles);
    assert_eq!(visible_settings_section(section), section);
}

#[test]
fn the_endpoint_form_offers_chat_completions_offline_and_keeps_another_protocol() {
    use ai::api_keys::CustomEndpointSchema::{
        AnthropicMessages, OpenaiChatCompletions, OpenaiResponses,
    };
    {
        let _online = override_offline(false);
        assert_eq!(
            offered_endpoint_schemas(OpenaiChatCompletions),
            [OpenaiChatCompletions, OpenaiResponses, AnthropicMessages]
        );
    }
    let _offline = override_offline(true);
    assert_eq!(
        offered_endpoint_schemas(OpenaiChatCompletions),
        [OpenaiChatCompletions]
    );
    assert_eq!(
        offered_endpoint_schemas(AnthropicMessages),
        [OpenaiChatCompletions, AnthropicMessages]
    );
}

const ACTION_PERMISSIONS: [ActionPermission; 4] = [
    ActionPermission::AgentDecides,
    ActionPermission::AlwaysAllow,
    ActionPermission::AlwaysAsk,
    ActionPermission::Unknown,
];

const PERMISSION_ROWS: [PermissionRow; 3] = [
    PermissionRow::ApplyCodeDiffs,
    PermissionRow::ReadFiles,
    PermissionRow::ExecuteCommands,
];

#[test]
fn online_every_permission_row_keeps_the_upstream_description() {
    let _online = override_offline(false);
    for row in PERMISSION_ROWS {
        for permission in ACTION_PERMISSIONS {
            assert_eq!(
                permission_description(row, permission),
                permission.description(),
                "{row:?}, {permission:?}"
            );
        }
    }
}

#[test]
fn offline_agent_decides_describes_the_rule_each_row_applies() {
    let _offline = override_offline(true);
    let decides = |row| permission_description(row, ActionPermission::AgentDecides);

    let commands = decides(PermissionRow::ExecuteCommands);
    for fact in [
        "every part",
        "command allowlist",
        "command denylist",
        "redirection",
        "asks first",
    ] {
        assert!(commands.contains(fact), "{fact:?} is missing: {commands}");
    }
    assert!(decides(PermissionRow::ApplyCodeDiffs).contains("waits for your review"));
    assert!(decides(PermissionRow::ReadFiles).contains("session's workspace"));

    for row in PERMISSION_ROWS {
        assert_ne!(decides(row), ActionPermission::AgentDecides.description());
        assert_eq!(
            permission_description(row, ActionPermission::Unknown),
            decides(row),
            "{row:?}: an unknown permission is checked as the agent deciding"
        );
        for permission in [ActionPermission::AlwaysAllow, ActionPermission::AlwaysAsk] {
            assert_eq!(
                permission_description(row, permission),
                permission.description(),
                "{row:?}, {permission:?}"
            );
        }
    }
}

const ASK_QUESTION_PERMISSIONS: [AskUserQuestionPermission; 4] = [
    AskUserQuestionPermission::Never,
    AskUserQuestionPermission::AskExceptInAutoApprove,
    AskUserQuestionPermission::AlwaysAsk,
    AskUserQuestionPermission::Unknown,
];

#[test]
fn online_every_ask_question_choice_is_offered_and_shown_as_stored() {
    let _online = override_offline(false);
    for permission in ASK_QUESTION_PERMISSIONS {
        assert!(
            offers_ask_question_choice(permission.label()),
            "{permission:?}"
        );
        assert_eq!(shown_ask_question_permission(permission), permission);
    }
}

#[test]
fn offline_asking_unless_auto_approve_is_not_offered_and_shows_as_always_asking() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove, Never, Unknown};

    let _offline = override_offline(true);
    assert!(!offers_ask_question_choice(AskExceptInAutoApprove.label()));
    assert!(offers_ask_question_choice(Never.label()));
    assert!(offers_ask_question_choice(AlwaysAsk.label()));

    for (stored, shown) in [
        (Never, Never),
        (AskExceptInAutoApprove, AlwaysAsk),
        (AlwaysAsk, AlwaysAsk),
        (Unknown, AlwaysAsk),
    ] {
        assert_eq!(shown_ask_question_permission(stored), shown, "{stored:?}");
        assert!(offers_ask_question_choice(shown.label()), "{shown:?}");
    }
}

#[test]
fn the_selected_ask_question_choice_is_an_offered_one() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove, Never, Unknown};

    for (offline, expected) in [
        (
            false,
            [
                (Never, Never),
                (AskExceptInAutoApprove, AskExceptInAutoApprove),
                (AlwaysAsk, AlwaysAsk),
                (Unknown, AskExceptInAutoApprove),
            ],
        ),
        (
            true,
            [
                (Never, Never),
                (AskExceptInAutoApprove, AlwaysAsk),
                (AlwaysAsk, AlwaysAsk),
                (Unknown, AlwaysAsk),
            ],
        ),
    ] {
        let _mode = override_offline(offline);
        for (stored, selected) in expected {
            assert_eq!(
                selected_ask_question_choice(stored),
                selected,
                "offline: {offline}, {stored:?}"
            );
            assert!(offers_ask_question_choice(selected.label()), "{selected:?}");
        }
    }
}

#[test]
fn the_description_of_always_asking_names_auto_approve_only_online() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove, Never};

    {
        let _offline = override_offline(true);
        for stored in [AskExceptInAutoApprove, AlwaysAsk] {
            assert!(
                !ask_question_description(stored).contains("auto-approve"),
                "{stored:?}"
            );
        }
        assert_eq!(ask_question_description(Never), Never.description());
    }
    let _online = override_offline(false);
    for stored in [Never, AskExceptInAutoApprove, AlwaysAsk] {
        assert_eq!(ask_question_description(stored), stored.description());
    }
}

const UPSTREAM_TEXT: &str = "Text the upstream page shows.";

#[test]
fn online_the_profile_and_base_model_descriptions_stay_upstream() {
    let _online = override_offline(false);
    assert_eq!(profiles_section_description(UPSTREAM_TEXT), UPSTREAM_TEXT);
    assert_eq!(base_model_description(UPSTREAM_TEXT), UPSTREAM_TEXT);
}

#[test]
fn offline_the_profile_and_base_model_descriptions_say_what_the_harness_does() {
    let _offline = override_offline(true);
    let profiles = profiles_section_description(UPSTREAM_TEXT);
    let profiles: &str = &profiles;
    let base_model = base_model_description(UPSTREAM_TEXT);

    for fact in [
        "when it asks for your approval",
        engine_label(AgentEngine::DirectModel),
        engine_label(AgentEngine::ExternalAgent),
        "keeps its own permissions and model",
    ] {
        assert!(profiles.contains(fact), "{fact:?} is missing: {profiles}");
    }
    assert!(base_model.contains("every request"), "{base_model}");
    for (text, claim) in [
        (profiles, "planning"),
        (profiles, "project"),
        (base_model, "planning"),
        (base_model, "automatically"),
    ] {
        assert!(
            !text.contains(claim),
            "{claim:?} is claimed offline: {text}"
        );
    }
}

#[test]
fn offline_the_profiles_page_lists_only_the_default_profile() {
    let default = ExecutionProfileId::default_profile();
    let other = ExecutionProfileId::new();
    let all = || vec![default.clone(), other.clone()];
    {
        let _online = override_offline(false);
        assert_eq!(listed_profile_ids(all(), default.clone()), all());
    }
    let _offline = override_offline(true);
    assert_eq!(
        listed_profile_ids(all(), default.clone()),
        std::slice::from_ref(&default)
    );
    assert_eq!(
        listed_profile_ids(vec![other.clone(), default.clone()], default.clone()),
        [default]
    );
}

#[test]
fn the_read_files_description_tells_where_reads_run_without_approval_offline() {
    use ActionPermission::{AgentDecides, AlwaysAllow, AlwaysAsk, Unknown};
    {
        let _online = override_offline(false);
        for permission in [AgentDecides, Unknown, AlwaysAllow, AlwaysAsk] {
            assert_eq!(
                permission_description(PermissionRow::ReadFiles, permission),
                permission.description(),
                "{permission:?}"
            );
        }
    }
    let _offline = override_offline(true);
    for permission in [AgentDecides, Unknown] {
        let description = permission_description(PermissionRow::ReadFiles, permission);
        assert!(
            description.contains("workspace") && description.contains("directory allowlist"),
            "{permission:?}: {description}"
        );
    }
    for permission in [AlwaysAllow, AlwaysAsk] {
        assert_eq!(
            permission_description(PermissionRow::ReadFiles, permission),
            permission.description(),
            "{permission:?}"
        );
    }
}

/// What a pane's attachment entry points offer.
#[derive(Debug, PartialEq)]
struct AttachmentEntryPoints {
    /// The gate, which the developer input's attach button follows.
    offered: bool,
    /// The agent toolbar's attach button.
    attach_button: bool,
    /// The context key the attach binding needs, in the terminal and in its input.
    binding_in_terminal: bool,
    binding_in_input: bool,
}

const ATTACHMENTS_OFFERED: AttachmentEntryPoints = AttachmentEntryPoints {
    offered: true,
    attach_button: true,
    binding_in_terminal: true,
    binding_in_input: true,
};

const ATTACHMENTS_REFUSED: AttachmentEntryPoints = AttachmentEntryPoints {
    offered: false,
    attach_button: false,
    binding_in_terminal: false,
    binding_in_input: false,
};

fn attachment_entry_points(app: &App, pane: &ViewHandle<TerminalView>) -> AttachmentEntryPoints {
    let surface = pane.id();
    let input = pane.read(app, |view, _| view.input().clone());
    AttachmentEntryPoints {
        offered: app.read(|ctx| offers_attachments(surface, ctx)),
        attach_button: !app
            .read(|ctx| hides_agent_toolbar_item(&AgentToolbarItemKind::FileAttach, surface, ctx)),
        binding_in_terminal: pane.read(app, |view, ctx| {
            view.keymap_context(ctx).set.contains(CAN_ATTACH_FILE_KEY)
        }),
        binding_in_input: input.read(app, |input, ctx| {
            input.keymap_context(ctx).set.contains(CAN_ATTACH_FILE_KEY)
        }),
    }
}

#[test]
fn offline_the_attachment_entry_points_follow_the_engine() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let pane = add_window_with_terminal(&mut app, None);
        for (engine, expected) in [
            (AgentEngine::DirectModel, ATTACHMENTS_OFFERED),
            (AgentEngine::ExternalAgent, ATTACHMENTS_REFUSED),
            (AgentEngine::DirectModel, ATTACHMENTS_OFFERED),
        ] {
            set_engine(&mut app, engine);
            assert_eq!(attachment_entry_points(&app, &pane), expected, "{engine:?}");
        }
    });
}

#[test]
fn online_the_attachment_entry_points_do_not_depend_on_the_engine() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let pane = add_window_with_terminal(&mut app, None);
        for engine in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, engine);
            assert_eq!(
                attachment_entry_points(&app, &pane),
                ATTACHMENTS_OFFERED,
                "{engine:?}"
            );
        }
    });
}

/// The attach button and binding of a pane that runs a CLI agent hand the picked file's path to
/// that agent's input.
#[test]
fn a_cli_agent_in_the_pane_keeps_the_attachment_entry_points_under_the_external_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = external_agent_pane(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        assert_eq!(attachment_entry_points(&app, &pane), ATTACHMENTS_REFUSED);

        let session = CLIAgentSession {
            agent: CLIAgent::Claude,
            status: CLIAgentSessionStatus::InProgress,
            session_context: CLIAgentSessionContext::default(),
            input_state: CLIAgentInputState::Closed,
            should_auto_toggle_input: false,
            listener: None,
            plugin_version: None,
            remote_host: None,
            draft_text: None,
            custom_command_prefix: None,
            received_rich_notification: false,
        };
        let surface = pane.id();
        CLIAgentSessionsModel::handle(&app).update(&mut app, |sessions, ctx| {
            sessions.set_session(surface, session, ctx);
        });

        assert_eq!(attachment_entry_points(&app, &pane), ATTACHMENTS_OFFERED);
    });
}

/// A one-pixel PNG in base64.
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn png_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(PNG_BASE64)
        .expect("the PNG is base64")
}

fn png_file(dir: &Path) -> String {
    let path = dir.join("dot.png");
    std::fs::write(&path, png_bytes()).expect("the PNG is written");
    path.to_str().expect("a UTF-8 path").to_owned()
}

fn paste(app: &mut App, pane: &ViewHandle<TerminalView>, content: ClipboardContent) {
    app.update(|ctx| ctx.clipboard().write(content));
    let editor = pane.read(app, |view, ctx| view.input().as_ref(ctx).editor().clone());
    editor.update(app, |editor, ctx| editor.paste(ctx));
}

/// Pastes `path` into the pane's input the way a file copied in a file manager is pasted.
fn paste_path(app: &mut App, pane: &ViewHandle<TerminalView>, path: &str) {
    paste(
        app,
        pane,
        ClipboardContent {
            plain_text: path.to_owned(),
            paths: Some(vec![path.to_owned()]),
            html: None,
            images: None,
        },
    );
}

/// Pastes a one-pixel PNG into the pane's input the way a copied screenshot is pasted.
fn paste_image_data(app: &mut App, pane: &ViewHandle<TerminalView>) {
    paste(
        app,
        pane,
        ClipboardContent {
            plain_text: String::new(),
            paths: None,
            html: None,
            images: Some(vec![ImageData {
                data: png_bytes(),
                mime_type: "image/png".to_owned(),
                filename: None,
            }]),
        },
    );
}

/// Drops the image file at `path` on the pane, returning how many images the drop attached; the
/// drop handlers insert the paths of the others as text.
fn drop_image_path(app: &mut App, pane: &ViewHandle<TerminalView>, path: &str) -> usize {
    let input = pane.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| {
        input.handle_pasted_or_dragdropped_image_filepaths(vec![path.to_owned()], ctx)
    })
}

fn input_text(app: &App, pane: &ViewHandle<TerminalView>) -> String {
    pane.read(app, |view, ctx| view.input().as_ref(ctx).buffer_text(ctx))
}

fn pending_image_count(app: &App, pane: &ViewHandle<TerminalView>) -> usize {
    pane.read(app, |view, ctx| {
        view.ai_context_model().as_ref(ctx).pending_images().len()
    })
}

fn staged_attachment_count(app: &App, pane: &ViewHandle<TerminalView>) -> usize {
    pane.read(app, |view, ctx| {
        view.ai_context_model()
            .as_ref(ctx)
            .pending_attachments()
            .len()
    })
}

/// Stages a text file in the pane's input, where the attach button's file picker puts it.
fn stage_file(app: &mut App, pane: &ViewHandle<TerminalView>) {
    let context_model = pane.read(app, |view, _| view.ai_context_model().clone());
    context_model.update(app, |context_model, ctx| {
        context_model.append_pending_attachments(
            vec![PendingAttachment::File(PendingFile {
                file_name: "notes.txt".to_owned(),
                file_path: "/Users/someone/notes.txt".into(),
                mime_type: "text/plain".to_owned(),
            })],
            ctx,
        );
    });
}

/// Saves an endpoint whose model takes images; the harness calls it.
fn add_an_endpoint_taking_images(app: &mut App) {
    app.update(|ctx| {
        custom_endpoints::add(
            CustomEndpointParams {
                name: "Local endpoint".to_owned(),
                url: "http://localhost:11434/v1".to_owned(),
                api_key: String::new(),
                models: vec![(
                    "local-model".to_owned(),
                    None,
                    Some("00000000-0000-4000-8000-0000000010ca".to_owned()),
                )],
                schema: CustomEndpointSchema::OpenaiChatCompletions,
            },
            ctx,
        )
    })
    .expect("a local endpoint is saved");
}

/// The text of every toast shown from now on.
fn record_toasts(app: &mut App) -> Rc<RefCell<Vec<String>>> {
    let toasts = app.add_singleton_model(|_| ToastStack);
    let shown = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&shown);
    app.update(|ctx| {
        ctx.subscribe_to_model(&toasts, move |_, event, _| {
            if let ToastStackEvent::AddEphemeralToast { toast, .. }
            | ToastStackEvent::AddPersistentToast { toast, .. } = event
            {
                recorded.borrow_mut().push(toast.main_text().to_owned());
            }
        });
    });
    shown
}

fn assert_one_removal_notice(toasts: &RefCell<Vec<String>>) {
    let toasts = toasts.borrow();
    let [notice] = toasts.as_slice() else {
        panic!("expected one notice, got {toasts:?}");
    };
    assert!(notice.contains("removed"), "{notice}");
}

/// Runs a CLI agent in the pane with its rich input open.
fn open_cli_agent_input(app: &mut App, pane: &ViewHandle<TerminalView>) {
    let surface = pane.id();
    CLIAgentSessionsModel::handle(&*app).update(app, |sessions, ctx| {
        sessions.set_session(surface, cli_agent_session(), ctx);
        sessions.open_input(
            surface,
            CLIAgentInputEntrypoint::CtrlG,
            InputConfig {
                input_type: InputType::AI,
                is_locked: true,
            },
            false,
            false,
            ctx,
        );
    });
}

fn cli_agent_session() -> CLIAgentSession {
    CLIAgentSession {
        agent: CLIAgent::Claude,
        status: CLIAgentSessionStatus::InProgress,
        session_context: CLIAgentSessionContext::default(),
        input_state: CLIAgentInputState::Closed,
        should_auto_toggle_input: false,
        listener: None,
        plugin_version: None,
        remote_host: None,
        draft_text: None,
        custom_command_prefix: None,
        received_rich_notification: false,
    }
}

/// Waits until the pane's input has finished processing the images handed to it.
async fn finish_image_processing(app: &mut App, pane: &ViewHandle<TerminalView>) {
    let editor = pane.read(app, |view, ctx| view.input().as_ref(ctx).editor().clone());
    let finished = Rc::new(RefCell::new(false));
    let recorded = Rc::clone(&finished);
    app.update(|ctx| {
        ctx.subscribe_to_view(&editor, move |_, event, _| {
            if let EditorEvent::ProcessingAttachedImages(false) = event {
                *recorded.borrow_mut() = true;
            }
        });
    });
    settle(app, |_| *finished.borrow()).await;
}

/// An app whose model takes images, returning the toasts it shows.
fn app_taking_images(app: &mut App) -> Rc<RefCell<Vec<String>>> {
    initialize_app_for_terminal_view(app);
    add_an_endpoint_taking_images(app);
    record_toasts(app)
}

#[test]
fn offline_attachments_staged_for_the_harness_are_removed_with_a_notice_when_the_setting_turns_to_the_external_agent()
 {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        let toasts = app_taking_images(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        paste_image_data(&mut app, &pane);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 1).await;
        stage_file(&mut app, &pane);
        assert_eq!(staged_attachment_count(&app, &pane), 2);

        set_engine(&mut app, AgentEngine::ExternalAgent);

        assert_eq!(staged_attachment_count(&app, &pane), 0);
        assert_one_removal_notice(&toasts);
    });
}

#[test]
fn online_staged_attachments_stay_when_the_engine_setting_changes() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        let toasts = record_toasts(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        stage_file(&mut app, &pane);

        set_engine(&mut app, AgentEngine::ExternalAgent);

        assert_eq!(staged_attachment_count(&app, &pane), 1);
        assert_eq!(*toasts.borrow(), Vec::<String>::new());
    });
}

/// The setting stays on the direct engine: only the conversation the pane shows decides.
#[test]
fn offline_attachments_staged_for_the_harness_are_removed_with_a_notice_when_the_pane_shows_an_external_agent_conversation()
 {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        let toasts = app_taking_images(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        paste_image_data(&mut app, &pane);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 1).await;
        stage_file(&mut app, &pane);

        PaneConversation::AnsweredByTheHarness.show_in(&mut app, &pane);
        assert_eq!(staged_attachment_count(&app, &pane), 2);
        assert_eq!(*toasts.borrow(), Vec::<String>::new());

        PaneConversation::AnsweredByTheExternalAgent.show_in(&mut app, &pane);
        assert_eq!(staged_attachment_count(&app, &pane), 0);
        assert_one_removal_notice(&toasts);
    });
}

/// Under the external agent, a pane that shows a conversation the harness answers takes
/// attachments until it leaves that conversation.
#[test]
fn offline_attachments_staged_in_a_harness_conversation_are_removed_with_a_notice_when_the_pane_leaves_it_under_the_external_agent()
 {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        let toasts = app_taking_images(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let pane = add_window_with_terminal(&mut app, None);
        let mut conversation = PaneConversation::AnsweredByTheHarness
            .conversation()
            .expect("a conversation");
        conversation.append_root_exchange_for_test(earlier_exchange());
        open_in_agent_view(&mut app, &pane, conversation);
        paste_image_data(&mut app, &pane);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 1).await;

        close_agent_view(&mut app, &pane);

        assert_eq!(staged_attachment_count(&app, &pane), 0);
        assert_one_removal_notice(&toasts);
    });
}

/// Images pasted and dropped for a CLI agent stay staged while it runs, closing its input keeps
/// them for when it reopens, and they leave with the agent once the external agent answers the
/// pane.
#[test]
fn offline_attachments_staged_for_a_cli_agent_are_removed_with_a_notice_when_it_ends_under_the_external_agent()
 {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        let toasts = app_taking_images(&mut app);
        let _rich_input = FeatureFlag::CLIAgentRichInput.override_enabled(true);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let pane = add_window_with_terminal(&mut app, None);
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = png_file(dir.path());
        open_cli_agent_input(&mut app, &pane);

        paste_image_data(&mut app, &pane);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 1).await;
        assert_eq!(drop_image_path(&mut app, &pane, &path), 1);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 2).await;

        let surface = pane.id();
        CLIAgentSessionsModel::handle(&app).update(&mut app, |sessions, ctx| {
            sessions.close_input(surface, false, ctx);
        });
        assert_eq!(staged_attachment_count(&app, &pane), 2);
        assert_eq!(*toasts.borrow(), Vec::<String>::new());

        CLIAgentSessionsModel::handle(&app).update(&mut app, |sessions, ctx| {
            sessions.remove_session(surface, ctx);
        });
        assert_eq!(staged_attachment_count(&app, &pane), 0);
        assert_one_removal_notice(&toasts);
    });
}

/// The harness takes what was staged for the CLI agent, as online.
#[test]
fn offline_attachments_staged_for_a_cli_agent_stay_when_it_ends_under_the_direct_engine() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        let toasts = app_taking_images(&mut app);
        let _rich_input = FeatureFlag::CLIAgentRichInput.override_enabled(true);
        let pane = add_window_with_terminal(&mut app, None);
        open_cli_agent_input(&mut app, &pane);
        paste_image_data(&mut app, &pane);
        settle(&mut app, |app| staged_attachment_count(app, &pane) == 1).await;

        let surface = pane.id();
        CLIAgentSessionsModel::handle(&app).update(&mut app, |sessions, ctx| {
            sessions.remove_session(surface, ctx);
        });

        assert_eq!(staged_attachment_count(&app, &pane), 1);
        assert_eq!(*toasts.borrow(), Vec::<String>::new());
    });
}

/// A pasted image is processed in the background; the external agent takes the pane before it is
/// done.
#[test]
fn offline_an_image_still_processing_when_the_external_agent_takes_the_pane_is_not_staged() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        app_taking_images(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        paste_image_data(&mut app, &pane);
        set_engine(&mut app, AgentEngine::ExternalAgent);

        finish_image_processing(&mut app, &pane).await;

        assert_eq!(staged_attachment_count(&app, &pane), 0);
    });
}

/// Everything else a drop or a paste needs to attach an image holds in both panes: the agent view,
/// image context, a model that takes images and, for the drop, an empty input. Only the engine
/// tells them apart.
#[test]
fn dropped_and_pasted_images_are_attached_under_the_harness_and_left_as_text_otherwise() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        add_an_endpoint_taking_images(&mut app);
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = png_file(dir.path());

        set_engine(&mut app, AgentEngine::ExternalAgent);
        let external = add_window_with_terminal(&mut app, None);
        assert_eq!(drop_image_path(&mut app, &external, &path), 0);
        paste_path(&mut app, &external, &path);
        assert_eq!(
            input_text(&app, &external),
            path,
            "the paste inserts the path"
        );
        paste_image_data(&mut app, &external);
        assert_eq!(input_text(&app, &external), path, "the image adds no text");

        set_engine(&mut app, AgentEngine::DirectModel);
        let harness = add_window_with_terminal(&mut app, None);
        assert_eq!(drop_image_path(&mut app, &harness, &path), 1);
        settle(&mut app, |app| pending_image_count(app, &harness) == 1).await;
        paste_path(&mut app, &harness, &path);
        assert_eq!(input_text(&app, &harness), "", "the paste inserts no text");
        settle(&mut app, |app| pending_image_count(app, &harness) == 2).await;
        paste_image_data(&mut app, &harness);
        settle(&mut app, |app| pending_image_count(app, &harness) == 3).await;

        let_background_work_settle(&mut app).await;
        assert_eq!(pending_image_count(&app, &external), 0);
    });
}

/// The conversation the pane shows decides, against the setting in both directions.
#[test]
fn offline_the_attachment_entry_points_follow_the_engine_of_the_conversation_the_pane_shows() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _images = FeatureFlag::ImageAsContext.override_enabled(true);
        app_taking_images(&mut app);
        app.add_singleton_model(ImportedConfigModel::new);
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = png_file(dir.path());

        set_engine(&mut app, AgentEngine::DirectModel);
        let external = add_window_with_terminal(&mut app, None);
        PaneConversation::AnsweredByTheExternalAgent.show_in(&mut app, &external);
        assert_eq!(
            attachment_entry_points(&app, &external),
            ATTACHMENTS_REFUSED
        );
        assert_eq!(drop_image_path(&mut app, &external, &path), 0);
        paste_path(&mut app, &external, &path);
        assert_eq!(
            input_text(&app, &external),
            path,
            "the paste inserts the path"
        );
        paste_image_data(&mut app, &external);
        assert_eq!(input_text(&app, &external), path, "the image adds no text");

        set_engine(&mut app, AgentEngine::ExternalAgent);
        let harness = add_window_with_terminal(&mut app, None);
        PaneConversation::AnsweredByTheHarness.show_in(&mut app, &harness);
        assert_eq!(attachment_entry_points(&app, &harness), ATTACHMENTS_OFFERED);
        assert_eq!(drop_image_path(&mut app, &harness, &path), 1);
        settle(&mut app, |app| pending_image_count(app, &harness) == 1).await;
        paste_path(&mut app, &harness, &path);
        assert_eq!(input_text(&app, &harness), "", "the paste inserts no text");
        settle(&mut app, |app| pending_image_count(app, &harness) == 2).await;
        paste_image_data(&mut app, &harness);
        settle(&mut app, |app| pending_image_count(app, &harness) == 3).await;

        let_background_work_settle(&mut app).await;
        assert_eq!(staged_attachment_count(&app, &external), 0);
    });
}

/// The agent toolbar and the developer input show the attach buttons [`offers_attachments`]
/// decides on, so they redraw as soon as the engine setting changes.
#[test]
fn the_views_with_attach_buttons_redraw_when_the_engine_setting_changes() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        let pane_window = app.read(|ctx| pane.window_id(ctx));
        let footers = app
            .views_of_type::<AgentInputFooter>(pane_window)
            .expect("the pane's window is open");
        let button_bars = app
            .views_of_type::<UniversalDeveloperInputButtonBar>(pane_window)
            .expect("the pane's window is open");
        assert_eq!(footers.len(), 1, "the pane has one agent toolbar");
        assert_eq!(button_bars.len(), 1, "the pane has one developer input");
        let windows = [footers[0].id(), button_bars[0].id()]
            .map(|view| move_to_an_undrawn_window(&mut app, view, pane_window));
        assert!(
            windows
                .iter()
                .all(|window| !app.has_window_invalidations(*window))
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);

        for window in windows {
            assert!(app.has_window_invalidations(window));
        }
    });
}
