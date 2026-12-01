//! UI surfaces that Sublight hides in offline mode because they need a Warp account or server.
//! AI surfaces are included until the local agent backend replaces Warp's.

use warp_core::offline::is_offline;

use crate::menu::MenuItem;
use crate::settings_view::SettingsSection;
use crate::settings_view::nav::{SettingsNavItem, SettingsUmbrella};
use crate::workspace::WorkspaceAction;

const HIDDEN_SETTINGS_SECTIONS: &[SettingsSection] = &[
    SettingsSection::Account,
    SettingsSection::BillingAndUsage,
    SettingsSection::Referrals,
    SettingsSection::SharedBlocks,
    SettingsSection::Teams,
    SettingsSection::WarpDrive,
    SettingsSection::WarpAgent,
    SettingsSection::AgentProfiles,
    SettingsSection::Knowledge,
    SettingsSection::CodeIndexing,
    SettingsSection::CloudEnvironments,
    SettingsSection::WarpCloudAgentAPIKeys,
];

/// Suffixes of the "Enable …"/"Disable …" command palette toggles that have no effect without a
/// Warp account, telemetry or the hosted AI backend.
const HIDDEN_TOGGLE_SUFFIXES: &[&str] = &[
    "settings sync",
    "app analytics",
    "crash reporting",
    "cloud AI conversation storage",
    "shared block title generation",
    "Drive as agent context",
    "AI",
    "Active AI",
    "AI credit fallback",
    "Next Command",
    "Rules",
    "Suggested Rules",
    "'#' trigger for AI command search",
    "voice input",
    "prompt suggestions",
    "codebase index",
    "auto-indexing",
    "model picker in prompt",
    "conversation history in tools panel",
    "commit and pull request generation",
    "latest user prompt as conversation title in tab names",
];

/// Shown instead of a hidden settings section.
const FALLBACK_SETTINGS_SECTION: SettingsSection = SettingsSection::Appearance;

const HIDDEN_BINDINGS: &[&str] = &[
    // Account, billing and referrals.
    "workspace:log_out",
    "workspace:copy_access_token_to_clipboard",
    "workspace:show_settings_account_page",
    "workspace:show_settings_billing_and_usage_page",
    "workspace:show_settings_referrals_page",
    "workspace:show_settings_teams_page",
    "workspace:show_settings_shared_blocks_page",
    "workspace:show_settings_environments_page",
    "workspace:show_settings_code_page",
    "workspace:show_ai_settings_page",
    "workspace:show_invite_modal",
    "workspace:link_to_privacy_policy",
    "workspace:link_to_slack",
    "workspace:open_free_ai_removal_modal",
    "workspace:reset_free_ai_removal_modal_state",
    "workspace:open_build_plan_migration_modal",
    "workspace:reset_build_plan_migration_modal_state",
    "workspace:open_chatgpt_plan_modal",
    "workspace:reset_chatgpt_plan_modal_state",
    "workspace:debug_reset_aws_bedrock_login_banner_dismissed",
    "terminal:toggle_teams_modal",
    // Updates and changelog.
    "workspace:check_for_updates",
    "workspace:update_and_relaunch",
    "workspace:view_changelog",
    // Drive.
    "workspace:search_drive",
    "workspace:toggle_warp_drive",
    "workspace:left_panel_warp_drive",
    "workspace:create_team_notebook",
    "workspace:create_personal_notebook",
    "workspace:create_team_workflow",
    "workspace:create_personal_workflow",
    "workspace:create_team_folder",
    "workspace:create_personal_folder",
    "workspace:create_team_env_vars",
    "workspace:create_personal_env_vars",
    "workspace:create_team_ai_prompt",
    "workspace:create_personal_ai_prompt",
    "workspace:export_all_warp_drive_objects",
    "workspace:import_to_personal_drive",
    "workspace:import_to_team_drive",
    // Session and block sharing.
    "terminal:share_current_session",
    "terminal:stop_sharing_current_session",
    "terminal:open_share_block_modal",
    "pane:share_pane_contents",
    // Cloud agents and the upstream agent CLI.
    "workspace:install_cli",
    "workspace:uninstall_cli",
    "workspace:toggle_agent_management_view",
    "workspace:trigger_auto_handoff_to_cloud",
    "workspace:open_auto_handoff_sleep_modal",
    "workspace:reset_auto_handoff_sleep_modal_state",
    "workspace:open_oz_launch_modal",
    "workspace:reset_oz_launch_modal_state",
    "workspace:open_openwarp_launch_modal",
    "workspace:reset_openwarp_launch_modal_state",
    "workspace:open_orchestration_launch_modal",
    "workspace:reset_orchestration_launch_modal_state",
    "workspace:open_agent_cli_launch_modal",
    "workspace:reset_agent_cli_launch_modal_state",
    // AI, until the local agent backend lands.
    "workspace:toggle_conversation_list_view",
    "workspace:left_panel_agent_conversations",
    "workspace:toggle_ai_assistant",
    "workspace:show_hoa_onboarding_flow",
    "workspace:open_ai_fact_collection",
    "workspace:init_project_rules",
    "workspace:write_codebase_index",
    "workspace:install_opencode_warp_plugin",
    "workspace:use_local_opencode_warp_plugin",
    "terminal:ask_ai_assistant",
    "terminal:ask_ai_assistant_last_block",
    "terminal:generate_codebase_index",
    "terminal:agent_onboarding_flow_modality_no_project",
    "terminal:agent_onboarding_flow_modality_project",
    "terminal:agent_onboarding_flow_modality_terminal",
    "terminal:agent_onboarding_flow_universal_input_no_project",
    "terminal:agent_onboarding_flow_universal_input_project",
];

pub fn hides_settings_section(section: SettingsSection) -> bool {
    is_offline() && HIDDEN_SETTINGS_SECTIONS.contains(&section)
}

/// Removes hidden sections, and umbrellas left without subpages, from the settings sidebar.
/// Navigation, search and keyboard cycling all walk the sidebar items, so filtering them once
/// keeps hidden pages unreachable from every path.
pub fn retain_visible_nav_items(nav_items: &mut Vec<SettingsNavItem>) {
    nav_items.retain_mut(|item| match item {
        SettingsNavItem::Page(section) => !hides_settings_section(*section),
        SettingsNavItem::Umbrella(umbrella) => {
            let visible_subpages: Vec<_> = umbrella
                .subpages
                .iter()
                .copied()
                .filter(|section| !hides_settings_section(*section))
                .collect();
            // Rebuild so the per-subpage mouse states stay aligned with `subpages`.
            *umbrella = SettingsUmbrella::new(umbrella.label, visible_subpages);
            !umbrella.subpages.is_empty()
        }
    });
}

/// Returns `section`, or a visible fallback when `section` is hidden.
pub fn visible_settings_section(section: SettingsSection) -> SettingsSection {
    if hides_settings_section(section) {
        FALLBACK_SETTINGS_SECTION
    } else {
        section
    }
}

fn is_hidden_user_menu_action(action: &WorkspaceAction) -> bool {
    matches!(
        action,
        WorkspaceAction::ViewLatestChangelog
            | WorkspaceAction::JoinSlack
            | WorkspaceAction::SignupAnonymousUser
            | WorkspaceAction::ShowUpgrade
            | WorkspaceAction::ShowReferralSettingsPage
            | WorkspaceAction::LogOut
            | WorkspaceAction::ShowSettingsPage(SettingsSection::BillingAndUsage)
    )
}

/// Removes account, billing and community entries from the user menu.
pub fn strip_hidden_user_menu_items(items: &mut Vec<MenuItem<WorkspaceAction>>) {
    if !is_offline() {
        return;
    }
    items.retain(|item| {
        !matches!(item, MenuItem::Item(fields)
            if fields.on_select_action().is_some_and(is_hidden_user_menu_action))
    });
    // Drop separators left leading, doubled or trailing by the removals.
    let mut previous_was_separator = true;
    items.retain(|item| {
        let is_separator = matches!(item, MenuItem::Separator);
        let keep = !(is_separator && previous_was_separator);
        if keep {
            previous_was_separator = is_separator;
        }
        keep
    });
    if matches!(items.last(), Some(MenuItem::Separator)) {
        items.pop();
    }
}

/// Whether the command palette toggle whose enable description is `enable_description` is hidden.
pub fn hides_toggle_setting(enable_description: &str) -> bool {
    is_offline()
        && enable_description
            .strip_prefix("Enable ")
            .is_some_and(|suffix| HIDDEN_TOGGLE_SUFFIXES.contains(&suffix))
}

/// Filter for editable bindings; see [`warpui::AppContext::set_editable_binding_filter`].
pub fn is_binding_allowed(name: &str) -> bool {
    !(is_offline() && HIDDEN_BINDINGS.contains(&name))
}

#[cfg(test)]
#[path = "offline_ui_tests.rs"]
mod tests;
