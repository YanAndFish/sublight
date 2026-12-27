//! UI surfaces that Sublight hides in offline mode because they need a Warp account or server,
//! or Warp's own agent where the local agent answers instead.

use std::borrow::Cow;

use ai::api_keys::{ApiKeyManager, CustomEndpointSchema};
use ai::llm_id::LLMId;
use cloud_object_models::{ActionPermission, AskUserQuestionPermission};
use warp_core::offline::is_offline;
use warpui::{Action, AppContext, EntityId, ModelHandle, SingletonEntity as _, View, ViewContext};

use crate::ai::agent::conversation::AIConversation;
use crate::ai::agent_sdk::driver::harness::acp::local::options::{LocalAgentOptions, model_menu};
use crate::ai::blocklist::agent_view::agent_input_footer::toolbar_item::AgentToolbarItemKind;
use crate::ai::blocklist::{
    BlocklistAIContextEvent, BlocklistAIContextModel, BlocklistAIHistoryModel,
};
use crate::ai::execution_profiles::ExecutionProfileId;
use crate::ai::llms::LLMPreferences;
use crate::ai::native_harness::engine::{AgentEngine, engine_for_conversation, engine_for_pane};
use crate::menu::MenuItem;
use crate::search::ai_context_menu::view::AIContextMenuCategory;
use crate::search::slash_command_menu::static_commands::commands;
use crate::settings::{AISettings, AISettingsChangedEvent, FocusedTerminalInfo};
use crate::settings_view::nav::{SettingsNavItem, SettingsUmbrella};
use crate::settings_view::{SettingsSection, engine_label};
use crate::terminal::cli_agent_sessions::{CLIAgentSessionsModel, CLIAgentSessionsModelEvent};
use crate::terminal::model::block::Block;
use crate::terminal::view::{ContextMenuAction, InputContextMenuAction, TerminalAction};
use crate::view_components::DismissibleToast;
use crate::workspace::{ToastStack, WorkspaceAction};

const HIDDEN_SETTINGS_SECTIONS: &[SettingsSection] = &[
    SettingsSection::Account,
    SettingsSection::BillingAndUsage,
    SettingsSection::Referrals,
    SettingsSection::SharedBlocks,
    SettingsSection::Teams,
    SettingsSection::WarpDrive,
    SettingsSection::WarpAgent,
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
    "commit and pull request generation",
    "latest user prompt as conversation title in tab names",
    "include agent-executed commands in history",
];

/// Enable descriptions of the command palette toggles that do not start with "Enable ".
const HIDDEN_TOGGLE_DESCRIPTIONS: &[&str] = &[
    "Show Agent changelog in new agent conversation view",
    "Allow auto-approve to bypass command denylist",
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
    // Upstream's updater and changelog. This build's own update check is `crate::sublight_update`.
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
    // Warp's own agent: server-side AI, codebase indexing, rules, orchestration and the upstream
    // agent plugins.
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
    "terminal:cycle_next_orchestration_child_agent",
    "terminal:cycle_previous_orchestration_child_agent",
    "terminal:toggle_hide_cli_responses",
    "input:toggle_natural_language_command_search",
];

/// Agent-panel slash commands that need the hosted backend or Warp's own agent.
fn hidden_slash_commands() -> [&'static str; 18] {
    [
        // Installs a server as a Drive object, which needs an account and which the local agent
        // is not handed.
        commands::ADD_MCP.name,
        // Opens the upstream agent's rules file, which the local agent does not read.
        commands::OPEN_PROJECT_RULES.name,
        commands::INVOKE_SKILL.name,
        commands::ADD_PROMPT.name,
        commands::PROMPTS.name,
        commands::ADD_RULE.name,
        commands::OPEN_RULES.name,
        // Opens the inline selector of the server's models; the local agent's models are in the
        // model chip's menu.
        commands::MODEL.name,
        commands::PROFILE.name,
        commands::FORK.name,
        commands::FORK_AND_COMPACT.name,
        commands::FORK_FROM.name,
        commands::INIT.name,
        commands::CREATE_NEW_PROJECT.name,
        commands::USAGE.name,
        commands::COST.name,
        commands::COPY_DEBUGGING_ID.name,
        // Plan mode is Warp's agent's; the local agent would be sent the literal text.
        commands::PLAN.name,
    ]
}

pub fn hides_settings_section(section: SettingsSection) -> bool {
    is_offline() && HIDDEN_SETTINGS_SECTIONS.contains(&section)
}

/// The section shown in place of `section`. Offline, the models page stands in for the agent page:
/// it holds the endpoints and keys the agent page held, so it takes its place in the sidebar and
/// receives its links.
fn stand_in(section: SettingsSection) -> SettingsSection {
    match section {
        SettingsSection::WarpAgent if is_offline() => SettingsSection::AgentModels,
        section => section,
    }
}

/// Removes hidden sections, and umbrellas left without subpages, from the settings sidebar.
/// Navigation, search and keyboard cycling all walk the sidebar items, so filtering them once
/// keeps hidden pages unreachable from every path.
pub fn retain_visible_nav_items(nav_items: &mut Vec<SettingsNavItem>) {
    nav_items.retain_mut(|item| match item {
        SettingsNavItem::Page(section) => {
            *section = stand_in(*section);
            !hides_settings_section(*section)
        }
        SettingsNavItem::Umbrella(umbrella) => {
            let visible_subpages: Vec<_> = umbrella
                .subpages
                .iter()
                .copied()
                .map(stand_in)
                .filter(|section| !hides_settings_section(*section))
                .collect();
            // Rebuild so the per-subpage mouse states stay aligned with `subpages`.
            *umbrella = SettingsUmbrella::new(umbrella.label, visible_subpages);
            !umbrella.subpages.is_empty()
        }
    });
}

/// Returns the section that stands in for `section`, or a visible fallback when that is hidden.
pub fn visible_settings_section(section: SettingsSection) -> SettingsSection {
    let section = stand_in(section);
    if hides_settings_section(section) {
        FALLBACK_SETTINGS_SECTION
    } else {
        section
    }
}

/// The settings page that "Manage AI Autonomy permissions" links open. Offline the agent page is
/// not shown, and the profiles page holds the permissions the agent's tools are checked against.
pub fn autonomy_settings_section() -> SettingsSection {
    if is_offline() {
        SettingsSection::AgentProfiles
    } else {
        SettingsSection::WarpAgent
    }
}

/// Whether the profiles settings page leaves out the AI credit usage summary, which the server
/// reports.
pub fn hides_ai_usage_summary() -> bool {
    is_offline()
}

/// A row of the execution profile editor and of its summary card on the profiles page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileRow {
    FullTerminalUseModel,
    ContextWindow,
    InteractWithRunningCommands,
    RunOrchestratedAgents,
    /// The permission and its allow and deny lists.
    CallMcpServers,
    WebTools,
    PlanAutoSync,
}

/// Whether the profile editor and its summary card leave out `row`. The external agent reads its
/// own configuration. The harness reads two of these rows. The client checks the permission to
/// interact with running commands before each write of the harness's subagent, so that row stays.
/// The subagent calls the full terminal use model, but that row's list also offers the server's
/// `auto`, for which the harness calls the base model.
pub fn hides_profile_row(row: ProfileRow) -> bool {
    is_offline()
        && match row {
            ProfileRow::InteractWithRunningCommands => false,
            ProfileRow::FullTerminalUseModel
            | ProfileRow::ContextWindow
            | ProfileRow::RunOrchestratedAgents
            | ProfileRow::CallMcpServers
            | ProfileRow::WebTools
            | ProfileRow::PlanAutoSync => true,
        }
}

/// A permission whose choices include leaving the decision to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRow {
    ApplyCodeDiffs,
    ReadFiles,
    ExecuteCommands,
}

/// The description of `permission` for `row`. Offline, leaving the decision to the agent means
/// fixed rules decide: the harness marks every command as risky and not read-only, and the agent
/// never applies a code diff on its own.
pub fn permission_description(row: PermissionRow, permission: ActionPermission) -> &'static str {
    match permission {
        ActionPermission::AgentDecides | ActionPermission::Unknown if is_offline() => match row {
            PermissionRow::ApplyCodeDiffs => {
                "Every code diff waits for your review before it is applied."
            }
            PermissionRow::ReadFiles => {
                "Reads inside the session's workspace (its Git repository, or else its working \
                 directory) or the directory allowlist run without approval; reads anywhere else \
                 ask first."
            }
            PermissionRow::ExecuteCommands => {
                "A command runs without approval only if every part of it matches the command \
                 allowlist, no part matches the command denylist, and it has no redirection. Any \
                 other command asks first."
            }
        },
        ActionPermission::AgentDecides
        | ActionPermission::Unknown
        | ActionPermission::AlwaysAllow
        | ActionPermission::AlwaysAsk => permission.description(),
    }
}

/// Whether the ask-questions choice labelled `label` is offered. Offline a conversation's
/// auto-approve is never on, so asking unless auto-approve is on would behave as always asking.
pub fn offers_ask_question_choice(label: &str) -> bool {
    !(is_offline() && label == AskUserQuestionPermission::AskExceptInAutoApprove.label())
}

/// The ask-questions choice shown for the stored `permission`. Offline, asking unless auto-approve
/// is on shows as always asking, which it behaves as; the stored value is left as it is.
pub fn shown_ask_question_permission(
    permission: AskUserQuestionPermission,
) -> AskUserQuestionPermission {
    match permission {
        AskUserQuestionPermission::AskExceptInAutoApprove | AskUserQuestionPermission::Unknown
            if is_offline() =>
        {
            AskUserQuestionPermission::AlwaysAsk
        }
        AskUserQuestionPermission::Never
        | AskUserQuestionPermission::AskExceptInAutoApprove
        | AskUserQuestionPermission::AlwaysAsk
        | AskUserQuestionPermission::Unknown => permission,
    }
}

/// The offered ask-questions choice that stands for the stored `permission`: the shown one, with an
/// unknown permission standing for asking unless auto-approve is on, whose description it shares.
pub fn selected_ask_question_choice(
    permission: AskUserQuestionPermission,
) -> AskUserQuestionPermission {
    match shown_ask_question_permission(permission) {
        AskUserQuestionPermission::Unknown => AskUserQuestionPermission::AskExceptInAutoApprove,
        shown @ (AskUserQuestionPermission::Never
        | AskUserQuestionPermission::AskExceptInAutoApprove
        | AskUserQuestionPermission::AlwaysAsk) => shown,
    }
}

/// The description of the stored ask-questions `permission`. Offline a conversation's
/// auto-approve is never on, so the description of always asking leaves it out.
pub fn ask_question_description(permission: AskUserQuestionPermission) -> &'static str {
    match shown_ask_question_permission(permission) {
        AskUserQuestionPermission::AlwaysAsk if is_offline() => {
            "The Agent may ask a question and waits for your answer."
        }
        shown @ (AskUserQuestionPermission::Never
        | AskUserQuestionPermission::AskExceptInAutoApprove
        | AskUserQuestionPermission::AlwaysAsk
        | AskUserQuestionPermission::Unknown) => shown.description(),
    }
}

/// The description of the profiles section, `upstream` online. Offline it names the engine that
/// reads the profile: the harness checks the default profile's permissions and uses its base model,
/// and the external agent reads neither.
pub fn profiles_section_description(upstream: &'static str) -> Cow<'static, str> {
    if is_offline() {
        format!(
            "Under the {} engine, the profile sets what the agent may do, when it asks for your \
             approval, and which model it uses by default. Under the {} engine, that agent keeps \
             its own permissions and model.",
            engine_label(AgentEngine::DirectModel),
            engine_label(AgentEngine::ExternalAgent),
        )
        .into()
    } else {
        upstream.into()
    }
}

/// The description of a profile's base model, `upstream` online. Offline the harness neither
/// hands tasks to other models nor switches models on its own; a pane's model menu overrides the
/// profile's model for that pane.
pub fn base_model_description(upstream: &'static str) -> &'static str {
    if is_offline() {
        "The agent sends every request to this model, unless you pick another one from a pane's \
         model menu."
    } else {
        upstream
    }
}

/// Whether every pane runs under the default profile, whatever profile the pane holds. Offline no
/// pane can choose a profile, so one a pane holds from a restored snapshot, or from the pane it was
/// copied from, would apply without being shown.
pub fn applies_only_the_default_profile() -> bool {
    is_offline()
}

/// The profiles out of `all` that can be viewed and edited: only `default` where
/// [`applies_only_the_default_profile`].
pub fn listed_profile_ids(
    all: Vec<ExecutionProfileId>,
    default: ExecutionProfileId,
) -> Vec<ExecutionProfileId> {
    if applies_only_the_default_profile() {
        vec![default]
    } else {
        all
    }
}

/// The protocols the endpoint form offers for an endpoint that uses `current`. Offline the
/// in-process agent speaks only Chat Completions, so another protocol is listed only to keep it on
/// an endpoint that already uses it.
pub fn offered_endpoint_schemas(current: CustomEndpointSchema) -> Vec<CustomEndpointSchema> {
    [
        CustomEndpointSchema::OpenaiChatCompletions,
        CustomEndpointSchema::OpenaiResponses,
        CustomEndpointSchema::AnthropicMessages,
    ]
    .into_iter()
    .filter(|schema| {
        !is_offline()
            || *schema == CustomEndpointSchema::OpenaiChatCompletions
            || *schema == current
    })
    .collect()
}

/// Whether the harness can call the model `id`: a model of the user's, on an endpoint that speaks
/// Chat Completions.
pub fn harness_can_call(id: &LLMId, app: &AppContext) -> bool {
    ApiKeyManager::as_ref(app)
        .custom_endpoints()
        .iter()
        .any(|endpoint| {
            endpoint.schema == CustomEndpointSchema::OpenaiChatCompletions
                && endpoint
                    .models
                    .iter()
                    .any(|model| model.config_key == id.as_str())
        })
}

/// Whether the model `id` is offered for the CLI agent. Offline only the harness calls it, and one
/// the harness cannot call would give way to the base model without a word.
pub fn offers_cli_agent_model(id: &LLMId, app: &AppContext) -> bool {
    !is_offline() || harness_can_call(id, app)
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

/// Context menu entries that attach agent context the agent does not take (when
/// `takes_attached_context` is false), fork a conversation into one without an agent session, save
/// to Drive, or ask the server.
fn is_hidden_terminal_menu_action(action: &TerminalAction, takes_attached_context: bool) -> bool {
    if let TerminalAction::ContextMenu(ContextMenuAction::AskAI(_)) = action {
        return !takes_attached_context;
    }
    matches!(
        action,
        TerminalAction::ContextMenu(
            ContextMenuAction::ForkAIConversation { .. }
                | ContextMenuAction::ForkAIConversationFromBlock { .. }
                | ContextMenuAction::ForkAIConversationFromExactExchange { .. }
                | ContextMenuAction::SavePromptAsAgentModeWorkflow { .. }
        ) | TerminalAction::InputContextMenuItem(
            InputContextMenuAction::ShowAICommandSearch | InputContextMenuAction::AskWarpAI
        )
    )
}

/// Removes account, billing and community entries from the user menu.
pub fn strip_hidden_user_menu_items(items: &mut Vec<MenuItem<WorkspaceAction>>) {
    if is_offline() {
        strip_menu_items(items, is_hidden_user_menu_action);
    }
}

/// Removes the entries of the pane `terminal_view_id`'s context menu that do nothing with the agent
/// that answers it.
pub fn strip_hidden_terminal_menu_items(
    items: &mut Vec<MenuItem<TerminalAction>>,
    terminal_view_id: EntityId,
    app: &AppContext,
) {
    if is_offline() {
        let takes_attached_context = !agent_takes_text_only(Some(terminal_view_id), app);
        strip_menu_items(items, |action| {
            is_hidden_terminal_menu_action(action, takes_attached_context)
        });
        // The shortcut an Ask entry shows is a binding that is not registered offline.
        for item in items.iter_mut() {
            if let MenuItem::Item(fields) = item
                && let Some(TerminalAction::ContextMenu(ContextMenuAction::AskAI(_))) =
                    fields.on_select_action()
            {
                *fields = fields.clone().with_key_shortcut_label(None::<String>);
            }
        }
    }
}

fn strip_menu_items<A: Action + Clone>(
    items: &mut Vec<MenuItem<A>>,
    is_hidden: impl Fn(&A) -> bool,
) {
    items.retain(|item| {
        !matches!(item, MenuItem::Item(fields)
            if fields.on_select_action().is_some_and(&is_hidden))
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
        && (HIDDEN_TOGGLE_DESCRIPTIONS.contains(&enable_description)
            || enable_description
                .strip_prefix("Enable ")
                .is_some_and(|suffix| HIDDEN_TOGGLE_SUFFIXES.contains(&suffix)))
}

/// Bundled skills that are of no use without Warp's cloud, by directory name.
const HIDDEN_BUNDLED_SKILLS: &[&str] = &[
    // Writes the files that define a hosted agent factory.
    "factory-files",
    // Starts and manages hosted agents.
    "oz-platform",
];

/// Whether the bundled skill in the directory named `id` is left out of the skill catalog.
pub fn hides_bundled_skill(id: &str) -> bool {
    is_offline() && HIDDEN_BUNDLED_SKILLS.contains(&id)
}

/// Whether the slash command named `name` is neither listed nor run in any pane.
pub fn hides_slash_command(name: &str) -> bool {
    is_offline() && hidden_slash_commands().contains(&name)
}

/// Whether the slash command named `name` is neither listed nor run in the pane
/// `terminal_view_id`: in no pane, or not in this one.
pub fn hides_slash_command_in_pane(
    name: &str,
    terminal_view_id: EntityId,
    app: &AppContext,
) -> bool {
    hides_slash_command(name)
        || slash_commands_hidden_in_pane(terminal_view_id, app).contains(&name)
}

/// The slash commands hidden in the pane `terminal_view_id` unless the harness answers its next
/// prompt. Only the harness reads the count `/auto-compact` sets, and only the harness answers the
/// summary request of `/compact-and`; the external agent compacts on the text `/compact`.
pub fn slash_commands_hidden_in_pane(
    terminal_view_id: EntityId,
    app: &AppContext,
) -> Vec<&'static str> {
    if !is_offline() {
        vec![commands::AUTO_COMPACT.name]
    } else if agent_takes_text_only(Some(terminal_view_id), app) {
        vec![commands::AUTO_COMPACT.name, commands::COMPACT_AND.name]
    } else {
        Vec::new()
    }
}

/// Whether forking a conversation is hidden. The fork would have no agent session of its own, so
/// the local agent would answer it without the conversation so far.
pub fn hides_conversation_fork() -> bool {
    is_offline()
}

/// Whether the agent that answers the next prompt in the pane `terminal_view_id` (or in a new
/// conversation, for `None`) takes only the prompt's text. The external agent does; the harness
/// also takes attached blocks, selected text, images and files.
pub fn agent_takes_text_only(terminal_view_id: Option<EntityId>, app: &AppContext) -> bool {
    is_offline() && engine_for_pane(terminal_view_id, app) == AgentEngine::ExternalAgent
}

/// Whether the model of the CLI agent in the pane `terminal_view_id`, unless the user chose one the
/// harness [can call](harness_can_call), is the pane's base model rather than the first model of
/// the list. Offline the harness answers there, and the first model of the list is whichever
/// endpoint was added first, not one the user picked for the conversation.
pub fn cli_agent_model_follows_base_model(
    terminal_view_id: Option<EntityId>,
    app: &AppContext,
) -> bool {
    is_offline() && engine_for_pane(terminal_view_id, app) == AgentEngine::DirectModel
}

/// Whether the pane `terminal_view_id` takes images and files as attachments and may hold them
/// staged in its input: unless the agent that answers its next prompt takes only text. A CLI agent
/// running in the pane is the exception, since it is sent what is attached through its own input
/// whichever engine answers the pane's agent.
pub fn offers_attachments(terminal_view_id: EntityId, app: &AppContext) -> bool {
    !agent_takes_text_only(Some(terminal_view_id), app)
        || CLIAgentSessionsModel::as_ref(app)
            .session(terminal_view_id)
            .is_some()
}

/// Clears the images and files staged in the input of the pane `terminal_view_id` whenever the
/// pane stops [offering attachments](offers_attachments), and says so in a toast. Otherwise they
/// would stay in the input and be dropped from the next prompt without a word.
pub fn clear_attachments_no_longer_offered<V: View>(
    terminal_view_id: EntityId,
    context_model: &ModelHandle<BlocklistAIContextModel>,
    ctx: &mut ViewContext<V>,
) {
    // Weak: a subscription to a singleton outlives the pane, and the model keeps the pane's terminal
    // alive.
    let staged = context_model.downgrade();
    ctx.subscribe_to_model(&AISettings::handle(ctx), move |_, _, event, ctx| {
        if matches!(event, AISettingsChangedEvent::AgentEngine { .. })
            && let Some(staged) = staged.upgrade(ctx)
        {
            clear_attachments_not_offered(terminal_view_id, &staged, ctx);
        }
    });
    ctx.subscribe_to_model(context_model, move |_, staged, event, ctx| {
        if matches!(event, BlocklistAIContextEvent::PendingQueryStateUpdated) {
            clear_attachments_not_offered(terminal_view_id, &staged, ctx);
        }
    });
    let staged = context_model.downgrade();
    ctx.subscribe_to_model(
        &CLIAgentSessionsModel::handle(ctx),
        move |_, _, event, ctx| {
            if let CLIAgentSessionsModelEvent::Ended {
                terminal_view_id: ended,
                ..
            } = event
                && *ended == terminal_view_id
                && let Some(staged) = staged.upgrade(ctx)
            {
                clear_attachments_not_offered(terminal_view_id, &staged, ctx);
            }
        },
    );
}

fn clear_attachments_not_offered<V: View>(
    terminal_view_id: EntityId,
    staged: &ModelHandle<BlocklistAIContextModel>,
    ctx: &mut ViewContext<V>,
) {
    if offers_attachments(terminal_view_id, ctx) {
        return;
    }
    let removed = staged.update(ctx, |staged, ctx| staged.take_pending_attachments(ctx));
    if removed.is_empty() {
        return;
    }
    let window_id = ctx.window_id();
    ToastStack::handle(ctx).update(ctx, |toasts, ctx| {
        toasts.add_ephemeral_toast(
            DismissibleToast::error(
                "Attached images and files were removed — the agent answering here takes only \
                 text."
                    .to_owned(),
            ),
            window_id,
            ctx,
        );
    });
}

/// Whether resuming `conversation` is offered after a stop or an error; never without one. The
/// harness resumes from the conversation's stored history; the external agent would be sent its
/// last unanswered prompt again, or nothing.
pub fn offers_resume(conversation: Option<&AIConversation>, app: &AppContext) -> bool {
    conversation.is_some_and(|conversation| {
        !(is_offline() && engine_for_conversation(conversation, app) == AgentEngine::ExternalAgent)
    })
}

/// Whether the "Use Agent" footer may show below the active `block` of the pane `terminal_view_id`.
/// Offline it shows where the harness answers: while the user holds a command the harness
/// monitored, to give it back to the command's conversation, and below a command the user started,
/// to ask the agent that answers the pane's next prompt about it. The external agent neither
/// monitors a command nor answers questions about one.
pub fn offers_use_agent_footer(
    block: &Block,
    terminal_view_id: EntityId,
    app: &AppContext,
) -> bool {
    if !is_offline() {
        return true;
    }
    if block.is_eligible_for_agent_handoff() {
        return block
            .ai_conversation_id()
            .and_then(|id| BlocklistAIHistoryModel::as_ref(app).conversation(&id))
            .is_some_and(|conversation| {
                engine_for_conversation(conversation, app) == AgentEngine::DirectModel
            });
    }
    engine_for_pane(Some(terminal_view_id), app) == AgentEngine::DirectModel
}

/// Whether the agent may not be brought into the command the pane's active `block` runs, by giving
/// the command back or by asking about it: wherever the "Use Agent" footer that offers it does not
/// show.
pub fn refuses_agent_for_running_command(
    block: &Block,
    terminal_view_id: EntityId,
    app: &AppContext,
) -> bool {
    (block.is_eligible_for_agent_handoff() || block.is_eligible_to_tag_in_agent())
        && !offers_use_agent_footer(block, terminal_view_id, app)
}

/// Whether the agent input toolbar of the pane `terminal_view_id` leaves out `item`. Context window
/// usage is the harness's, which reports it. The model list shows the models the external agent
/// offers the pane's conversation, or the model endpoints the harness calls.
pub fn hides_agent_toolbar_item(
    item: &AgentToolbarItemKind,
    terminal_view_id: EntityId,
    ctx: &AppContext,
) -> bool {
    is_offline()
        && match item {
            AgentToolbarItemKind::ModelSelector => {
                if agent_takes_text_only(Some(terminal_view_id), ctx) {
                    model_menu(terminal_view_id, ctx).is_none()
                } else {
                    LLMPreferences::as_ref(ctx)
                        .custom_llm_choices(ctx)
                        .as_slice()
                        .is_empty()
                }
            }
            AgentToolbarItemKind::FileAttach => !offers_attachments(terminal_view_id, ctx),
            AgentToolbarItemKind::ContextWindowUsage => {
                agent_takes_text_only(Some(terminal_view_id), ctx)
            }
            AgentToolbarItemKind::ContextChip(_)
            | AgentToolbarItemKind::NLDToggle
            | AgentToolbarItemKind::UsageSummary
            | AgentToolbarItemKind::RichInput
            | AgentToolbarItemKind::FileExplorer
            | AgentToolbarItemKind::VoiceInput
            | AgentToolbarItemKind::ShareSession
            | AgentToolbarItemKind::Settings
            | AgentToolbarItemKind::FastForwardToggle
            | AgentToolbarItemKind::HandoffToCloud => false,
        }
}

/// Re-renders the agent input toolbar whenever what [`hides_agent_toolbar_item`] decides may have
/// changed.
pub fn observe_agent_toolbar_items<V: View>(ctx: &mut ViewContext<V>) {
    let options = LocalAgentOptions::store(ctx);
    ctx.subscribe_to_model(&options, |_, _, _, ctx| ctx.notify());
    ctx.subscribe_to_model(&LLMPreferences::handle(ctx), |_, _, _, ctx| ctx.notify());
    observe_engine_setting(ctx);
}

/// Re-renders the view whenever the engine setting changes, on which [`agent_takes_text_only`]
/// and [`offers_resume`] depend.
pub fn observe_engine_setting<V: View>(ctx: &mut ViewContext<V>) {
    ctx.subscribe_to_model(&AISettings::handle(ctx), |_, _, event, ctx| {
        if matches!(event, AISettingsChangedEvent::AgentEngine { .. }) {
            ctx.notify();
        }
    });
}

/// Removes the `@` menu categories that insert agent context the focused pane's agent does not take
/// or invoke skills; files, commands and code symbols insert plain text and stay.
pub fn retain_visible_ai_context_categories(
    categories: &mut Vec<AIContextMenuCategory>,
    app: &AppContext,
) {
    if is_offline() {
        let focused_pane = FocusedTerminalInfo::as_ref(app)
            .terminal()
            .map(|terminal| terminal.id());
        let takes_blocks = !agent_takes_text_only(focused_pane, app);
        categories.retain(|category| match category {
            AIContextMenuCategory::Blocks => takes_blocks,
            AIContextMenuCategory::DiffSet
            | AIContextMenuCategory::Conversations
            | AIContextMenuCategory::Skills => false,
            AIContextMenuCategory::CurrentFolderFiles
            | AIContextMenuCategory::RepoFiles
            | AIContextMenuCategory::Commands
            | AIContextMenuCategory::Workflows
            | AIContextMenuCategory::Notebooks
            | AIContextMenuCategory::Plans
            | AIContextMenuCategory::Diffs
            | AIContextMenuCategory::Docs
            | AIContextMenuCategory::Tasks
            | AIContextMenuCategory::Rules
            | AIContextMenuCategory::Servers
            | AIContextMenuCategory::Terminal
            | AIContextMenuCategory::Web
            | AIContextMenuCategory::RecentDiff
            | AIContextMenuCategory::RecentBlock
            | AIContextMenuCategory::Code => true,
        });
    }
}

/// Whether a conversation's auto-approve may be turned on. Offline, the controls that turn it off
/// are hidden along with the fast-forward button, so once on it could not be turned off.
pub fn allows_enabling_auto_approve() -> bool {
    !is_offline()
}

/// The menu of an approval card's Accept button: `accept`, and `accept_and_auto_approve` where
/// [`allows_enabling_auto_approve`].
pub fn accept_menu_items<A: Action + Clone>(
    accept: MenuItem<A>,
    accept_and_auto_approve: MenuItem<A>,
) -> Vec<MenuItem<A>> {
    if allows_enabling_auto_approve() {
        vec![accept, accept_and_auto_approve]
    } else {
        vec![accept]
    }
}

/// Whether the read and search cards leave out the checkbox that offers to always allow file
/// access. It writes a legacy setting the read permission check does not consult, so offline,
/// where the read level, the directory allowlist and the files read earlier decide, it would
/// promise what does not happen.
pub fn hides_file_access_speedbump() -> bool {
    is_offline()
}

/// Filter for editable bindings; see [`warpui::AppContext::set_editable_binding_filter`].
pub fn is_binding_allowed(name: &str) -> bool {
    !(is_offline() && HIDDEN_BINDINGS.contains(&name))
}

#[cfg(test)]
#[path = "offline_ui_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "offline_ui_cards_tests.rs"]
mod cards_tests;

#[cfg(test)]
#[path = "offline_ui_profiles_tests.rs"]
mod profiles_tests;

#[cfg(test)]
#[path = "offline_ui_footer_tests.rs"]
mod footer_tests;

#[cfg(test)]
#[path = "offline_ui_ask_tests.rs"]
mod ask_tests;

#[cfg(test)]
#[path = "offline_ui_test_util.rs"]
pub(crate) mod test_util;
