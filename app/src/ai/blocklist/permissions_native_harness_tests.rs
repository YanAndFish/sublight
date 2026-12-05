//! Whether a `RunShellCommand` tool call runs without asking, for each combination of the
//! risk flags a harness sets on it and the execution profile, through the real proto-to-action
//! conversion and the permission check the shell command executor makes.

use warp_core::execution_mode::ExecutionMode;
use warp_multi_agent_api as api;
use warp_util::path::EscapeChar;
use warpui::{App, EntityId, ModelHandle};

use super::{
    BlocklistAIHistoryModel, BlocklistAIPermissions, CommandExecutionPermission,
    CommandExecutionPermissionAllowedReason, CommandExecutionPermissionDeniedReason,
};
use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::AIAgentActionType;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::execution_profiles::ActionPermission;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::mcp::templatable_manager::TemplatableMCPServerManager;
use crate::auth::AuthStateProvider;
use crate::cloud_object::model::persistence::CloudModel;
use crate::features::FeatureFlag;
use crate::network::NetworkStatus;
use crate::server::cloud_objects::update_manager::UpdateManager;
use crate::server::ids::ServerId;
use crate::server::sync_queue::SyncQueue;
use crate::settings::{AgentModeCommandExecutionPredicate, PrivacySettings};
use crate::terminal::cli_agent_sessions::CLIAgentSessionsModel;
use crate::test_util::settings::initialize_settings_for_tests_with_mode;
use crate::workspaces::team_tester::TeamTesterStatus;
use crate::workspaces::user_workspaces::{TeamContextForOperation, UserWorkspaces};
use crate::{
    AgentNotificationsModel, GlobalResourceHandles, GlobalResourceHandlesProvider, LaunchMode,
};

const PLAIN: &str = "cargo build";
const ALLOWLISTED: &str = "ls -la";
const DENYLISTED: &str = "bash -c 'echo hi'";

#[derive(Clone, Copy, Debug)]
struct RiskFlags {
    is_risky: bool,
    is_read_only: bool,
}

/// What a harness that leaves the flags unset sends.
const PROTO_DEFAULT: RiskFlags = RiskFlags {
    is_risky: false,
    is_read_only: false,
};
/// What the Sublight harness always sends.
const RISKY: RiskFlags = RiskFlags {
    is_risky: true,
    is_read_only: false,
};
const RISKY_READ_ONLY: RiskFlags = RiskFlags {
    is_risky: true,
    is_read_only: true,
};
const SAFE_READ_ONLY: RiskFlags = RiskFlags {
    is_risky: false,
    is_read_only: true,
};

const ALL_FLAGS: [RiskFlags; 4] = [PROTO_DEFAULT, RISKY, RISKY_READ_ONLY, SAFE_READ_ONLY];
const ALL_COMMANDS: [&str; 3] = [PLAIN, ALLOWLISTED, DENYLISTED];
const ALL_PERMISSIONS: [ActionPermission; 3] = [
    ActionPermission::AlwaysAsk,
    ActionPermission::AgentDecides,
    ActionPermission::AlwaysAllow,
];

struct State {
    conversation_id: AIConversationId,
    permissions: ModelHandle<BlocklistAIPermissions>,
    history: ModelHandle<BlocklistAIHistoryModel>,
    profiles: ModelHandle<AIExecutionProfilesModel>,
    terminal_view_id: EntityId,
}

/// The team [`UserWorkspaces::setup_test_workspace`] would use; no test here creates it, so
/// this resolves to no team, as in a teamless window.
fn scope() -> TeamContextForOperation {
    TeamContextForOperation::new_for_test(ServerId::from(2))
}

/// The permission singletons, with the profile's allowlist and denylist holding one entry each
/// in the shape of the shipped defaults (unit-test builds ship them empty).
fn initialize(app: &mut App) -> State {
    initialize_settings_for_tests_with_mode(app, ExecutionMode::App, false);
    let global_resource_handles = GlobalResourceHandles::mock(app);
    app.add_singleton_model(|_| GlobalResourceHandlesProvider::new(global_resource_handles));
    let history = app.add_singleton_model(|_| BlocklistAIHistoryModel::new(vec![], vec![], &[]));
    app.add_singleton_model(|_| CLIAgentSessionsModel::new());
    app.add_singleton_model(|_| ActiveAgentViewsModel::new());
    app.add_singleton_model(AgentNotificationsModel::new);
    let permissions = app.add_singleton_model(BlocklistAIPermissions::new);
    let terminal_view_id = EntityId::new();
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());
    app.add_singleton_model(SyncQueue::mock);
    app.add_singleton_model(|_| NetworkStatus::new());
    app.add_singleton_model(TeamTesterStatus::mock);
    app.add_singleton_model(UpdateManager::mock);
    app.add_singleton_model(CloudModel::mock);
    app.add_singleton_model(|_| TemplatableMCPServerManager::default());
    let profiles = app.add_singleton_model(|ctx| {
        AIExecutionProfilesModel::new(&LaunchMode::new_for_unit_test(), ctx)
    });
    app.add_singleton_model(PrivacySettings::mock);
    app.add_singleton_model(UserWorkspaces::default_mock);

    let conversation_id = history.update(app, |history, ctx| {
        history.start_new_conversation(terminal_view_id, false, false, false, ctx)
    });
    profiles.update(app, |model, ctx| {
        model.add_to_command_allowlist(
            model.active_profile(Some(terminal_view_id), ctx).id(),
            &AgentModeCommandExecutionPredicate::new_regex(r"ls(\s.*)?").unwrap(),
            ctx,
        );
        model.add_to_command_denylist(
            model.active_profile(Some(terminal_view_id), ctx).id(),
            &AgentModeCommandExecutionPredicate::new_regex(r"bash(\s.*)?").unwrap(),
            ctx,
        );
    });
    State {
        conversation_id,
        permissions,
        history,
        profiles,
        terminal_view_id,
    }
}

fn set_execute_commands(app: &mut App, state: &State, permission: ActionPermission) {
    let terminal_view_id = state.terminal_view_id;
    state.profiles.update(app, |model, ctx| {
        model.set_execute_commands(
            model.active_profile(Some(terminal_view_id), ctx).id(),
            &permission,
            ctx,
        );
    });
}

/// Converts the tool call as the client converts a streamed one, then asks the question the
/// shell command executor asks before running it.
fn decide(app: &App, state: &State, command: &str, flags: RiskFlags) -> CommandExecutionPermission {
    let action = AIAgentActionType::from(api::message::tool_call::RunShellCommand {
        command: command.to_owned(),
        is_risky: flags.is_risky,
        is_read_only: flags.is_read_only,
        ..Default::default()
    });
    let AIAgentActionType::RequestCommandOutput {
        is_read_only,
        is_risky,
        ..
    } = action
    else {
        panic!("a shell tool call converts to a command request");
    };
    state.permissions.read(app, |permissions, ctx| {
        permissions.can_autoexecute_command(
            &state.conversation_id,
            command,
            EscapeChar::Backslash,
            is_read_only.unwrap_or(false),
            is_risky,
            Some(state.terminal_view_id),
            &scope(),
            ctx,
        )
    })
}

/// Every cell of the table whose outcome differs from `expected`.
fn mismatches(
    app: &mut App,
    state: &State,
    expected: impl Fn(ActionPermission, &str, RiskFlags) -> bool,
) -> Vec<String> {
    let mut mismatches = Vec::new();
    for permission in ALL_PERMISSIONS {
        set_execute_commands(app, state, permission);
        for command in ALL_COMMANDS {
            for flags in ALL_FLAGS {
                let decision = decide(app, state, command, flags);
                if decision.is_allowed() != expected(permission, command, flags) {
                    mismatches.push(format!(
                        "{permission:?} {command:?} {flags:?}: {decision:?}"
                    ));
                }
            }
        }
    }
    mismatches
}

#[test]
fn risk_flags_decide_auto_execution_when_agent_decides_is_enabled() {
    App::test((), |mut app| async move {
        let _flag = FeatureFlag::AgentDecidesCommandExecution.override_enabled(true);
        let state = initialize(&mut app);
        let mismatches = mismatches(&mut app, &state, |permission, command, flags| {
            if command == DENYLISTED {
                return false;
            }
            match permission {
                ActionPermission::AlwaysAllow => true,
                ActionPermission::AlwaysAsk => command == ALLOWLISTED,
                ActionPermission::AgentDecides | ActionPermission::Unknown => {
                    !flags.is_risky || command == ALLOWLISTED || flags.is_read_only
                }
            }
        });
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        // The trap: flags left at their proto defaults read as "the model says it is safe".
        set_execute_commands(&mut app, &state, ActionPermission::AgentDecides);
        assert!(matches!(
            decide(&app, &state, PLAIN, PROTO_DEFAULT),
            CommandExecutionPermission::Allowed(
                CommandExecutionPermissionAllowedReason::AgentDecided
            )
        ));
        assert!(matches!(
            decide(&app, &state, PLAIN, RISKY),
            CommandExecutionPermission::Denied(
                CommandExecutionPermissionDeniedReason::AgentDecided
            )
        ));
        set_execute_commands(&mut app, &state, ActionPermission::AlwaysAllow);
        assert!(matches!(
            decide(&app, &state, DENYLISTED, RISKY),
            CommandExecutionPermission::Denied(
                CommandExecutionPermissionDeniedReason::ExplicitlyDenylisted
            )
        ));
    });
}

#[test]
fn risk_flags_only_matter_as_read_only_when_agent_decides_is_disabled() {
    App::test((), |mut app| async move {
        let _flag = FeatureFlag::AgentDecidesCommandExecution.override_enabled(false);
        let state = initialize(&mut app);
        let mismatches = mismatches(&mut app, &state, |permission, command, flags| {
            if command == DENYLISTED {
                return false;
            }
            match permission {
                ActionPermission::AlwaysAllow => true,
                ActionPermission::AlwaysAsk => command == ALLOWLISTED,
                ActionPermission::AgentDecides | ActionPermission::Unknown => {
                    command == ALLOWLISTED || flags.is_read_only
                }
            }
        });
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    });
}

#[test]
fn a_redirection_only_blocks_an_allowlisted_command_when_agent_decides() {
    App::test((), |mut app| async move {
        let _flag = FeatureFlag::AgentDecidesCommandExecution.override_enabled(true);
        let state = initialize(&mut app);
        let redirected = "ls -la > out.txt";

        set_execute_commands(&mut app, &state, ActionPermission::AgentDecides);
        assert!(matches!(
            decide(&app, &state, redirected, RISKY),
            CommandExecutionPermission::Denied(
                CommandExecutionPermissionDeniedReason::ContainsRedirection
            )
        ));
        assert!(matches!(
            decide(&app, &state, redirected, PROTO_DEFAULT),
            CommandExecutionPermission::Allowed(
                CommandExecutionPermissionAllowedReason::AgentDecided
            )
        ));

        set_execute_commands(&mut app, &state, ActionPermission::AlwaysAsk);
        assert!(matches!(
            decide(&app, &state, redirected, RISKY),
            CommandExecutionPermission::Allowed(
                CommandExecutionPermissionAllowedReason::ExplicitlyAllowlisted
            )
        ));
    });
}

#[test]
fn auto_approve_runs_risky_and_denylisted_commands_by_default() {
    App::test((), |mut app| async move {
        let _flag = FeatureFlag::AgentDecidesCommandExecution.override_enabled(true);
        let state = initialize(&mut app);
        set_execute_commands(&mut app, &state, ActionPermission::AlwaysAsk);
        let conversation_id = state.conversation_id;
        let terminal_view_id = state.terminal_view_id;
        state.history.update(&mut app, |history, ctx| {
            history.toggle_autoexecute_override(&conversation_id, terminal_view_id, ctx);
        });

        for command in ALL_COMMANDS {
            assert!(
                matches!(
                    decide(&app, &state, command, RISKY),
                    CommandExecutionPermission::Allowed(
                        CommandExecutionPermissionAllowedReason::RunToCompletion
                    )
                ),
                "{command}"
            );
        }
    });
}
