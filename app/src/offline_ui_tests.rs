use warp_core::offline::override_offline;

use super::*;
use crate::menu::MenuItemFields;

fn menu_item(label: &str, action: WorkspaceAction) -> MenuItem<WorkspaceAction> {
    MenuItemFields::new(label)
        .with_on_select_action(action)
        .into_item()
}

fn labels(items: &[MenuItem<WorkspaceAction>]) -> Vec<String> {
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
    assert!(hides_toggle_setting("Enable AI"));
    assert!(!hides_toggle_setting("Enable Zen Mode"));
    assert!(!hides_toggle_setting("Disable settings sync"));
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
    assert_eq!(agents.subpages, [SettingsSection::AgentMCPServers]);
    assert_eq!(agents.subpage_button_states.len(), 1);
    assert!(matches!(
        nav_items[1],
        SettingsNavItem::Page(SettingsSection::Appearance)
    ));
}
