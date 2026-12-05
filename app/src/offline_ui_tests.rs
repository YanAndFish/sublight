use warp_core::offline::override_offline;
use warpui::App;

use super::*;
use crate::menu::MenuItemFields;
use crate::terminal::view::AskAISource;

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
        "Show \"Use Agent\" footer",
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

#[test]
fn dead_slash_commands_are_hidden_offline() {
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
fn terminal_menus_drop_agent_context_and_fork_entries_offline() {
    let item = |label: &str, action: TerminalAction| -> MenuItem<TerminalAction> {
        MenuItemFields::new(label)
            .with_on_select_action(action)
            .into_item()
    };
    let menu = || {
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

    let mut online_items = menu();
    {
        let _online = override_offline(false);
        strip_hidden_terminal_menu_items(&mut online_items);
    }
    assert_eq!(online_items.len(), 6);

    let _offline = override_offline(true);
    let mut offline_items = menu();
    strip_hidden_terminal_menu_items(&mut offline_items);
    assert_eq!(labels(&offline_items), ["Copy", "---", "Paste"]);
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
    let pane = EntityId::new();
    let hides = |item: &AgentToolbarItemKind| {
        let item = item.clone();
        App::test((), move |app| async move {
            app.read(|ctx| hides_agent_toolbar_item(&item, pane, ctx))
        })
    };
    {
        let _online = override_offline(false);
        assert!(!hides(&AgentToolbarItemKind::ModelSelector));
        let mut categories = at_menu();
        retain_visible_ai_context_categories(&mut categories);
        assert_eq!(categories, at_menu());
    }

    let _offline = override_offline(true);
    for item in [
        AgentToolbarItemKind::ModelSelector,
        AgentToolbarItemKind::FileAttach,
        AgentToolbarItemKind::ContextWindowUsage,
    ] {
        assert!(hides(&item), "{item:?} should be hidden");
    }
    assert!(!hides(&AgentToolbarItemKind::NLDToggle));
    let mut categories = at_menu();
    retain_visible_ai_context_categories(&mut categories);
    assert_eq!(
        categories,
        [
            AIContextMenuCategory::RepoFiles,
            AIContextMenuCategory::Commands
        ]
    );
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
