//! Execution profiles as Sublight's GUI launch sees them: offline, with no account, backed by the
//! settings collection. Pins the default profile's contents and that creating, editing and
//! selecting profiles is written where a restart reads it back.

use settings::Setting as _;
use settings_value::SettingsValue as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::{App, EntityId, SingletonEntity as _};

use crate::LaunchMode;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::execution_profiles::{
    AIExecutionProfile, ActionPermission, AskUserQuestionPermission, ComputerUsePermission,
    ExecutionProfileId, ExecutionProfilesConfig, RunAgentsPermission, WriteToPtyPermission,
};
use crate::ai::mcp::TemplatableMCPServerManager;
use crate::auth::AuthStateProvider;
use crate::cloud_object::model::actions::ObjectActions;
use crate::cloud_object::model::persistence::CloudModel;
use crate::network::NetworkStatus;
use crate::server::cloud_objects::update_manager::UpdateManager;
use crate::server::sync_queue::SyncQueue;
use crate::settings::{
    AISettings, AgentModeCommandExecutionPredicate, DEFAULT_COMMAND_EXECUTION_ALLOWLIST,
    DEFAULT_COMMAND_EXECUTION_DENYLIST, ExecutionProfiles, PrivacySettings,
};
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspaces::team_tester::TeamTesterStatus;
use crate::workspaces::user_profiles::UserProfiles;
use crate::workspaces::user_workspaces::UserWorkspaces;

fn install_logged_out_singletons(app: &mut App) {
    initialize_settings_for_tests(app);
    app.add_singleton_model(|_| AuthStateProvider::new_logged_out_for_test());
    app.add_singleton_model(SyncQueue::mock);
    app.add_singleton_model(|_| NetworkStatus::new());
    app.add_singleton_model(TeamTesterStatus::mock);
    app.add_singleton_model(UpdateManager::mock);
    app.add_singleton_model(CloudModel::mock);
    app.add_singleton_model(|_| ObjectActions::new(Vec::new()));
    app.add_singleton_model(|_| TemplatableMCPServerManager::default());
    app.add_singleton_model(PrivacySettings::mock);
    app.add_singleton_model(|_| UserProfiles::new(Vec::new()));
    app.add_singleton_model(UserWorkspaces::default_mock);
}

fn new_profiles_model(app: &mut App) -> warpui::ModelHandle<AIExecutionProfilesModel> {
    app.add_model(|ctx| AIExecutionProfilesModel::new(&LaunchMode::new_for_unit_test(), ctx))
}

fn stored_profiles(app: &App) -> ExecutionProfilesConfig {
    app.read(|ctx| AISettings::as_ref(ctx).execution_profiles.value().clone())
}

fn predicate(regex: &str) -> AgentModeCommandExecutionPredicate {
    AgentModeCommandExecutionPredicate::new_regex(regex).expect("the test regex parses")
}

#[test]
fn offline_logged_out_default_profile_contents() {
    let _file_backed = FeatureFlag::FileBackedExecutionProfiles.override_enabled(true);
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        install_logged_out_singletons(&mut app);
        let model = new_profiles_model(&mut app);

        // Unit-test builds compile both preset lists empty, so the denylist below is empty here
        // even though a release build's default denylist is not.
        assert!(DEFAULT_COMMAND_EXECUTION_ALLOWLIST.is_empty());
        assert!(DEFAULT_COMMAND_EXECUTION_DENYLIST.is_empty());

        app.read(|ctx| {
            assert!(
                !AISettings::as_ref(ctx)
                    .execution_profiles
                    .is_value_explicitly_set(),
                "nothing is written before the first edit"
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.get_all_profile_ids(), [model.default_profile_id()]);
            assert_eq!(
                model.default_profile_id(),
                ExecutionProfileId::default_profile()
            );
            let default = model.default_profile(ctx);
            assert_eq!(default.sync_id(), None);
            let profile = default.data();
            assert_eq!(profile.name, "Default");
            assert!(profile.is_default_profile);
            assert_eq!(profile.execute_commands, ActionPermission::AlwaysAsk);
            assert_eq!(profile.apply_code_diffs, ActionPermission::AgentDecides);
            assert_eq!(profile.read_files, ActionPermission::AgentDecides);
            assert_eq!(profile.mcp_permissions, ActionPermission::AgentDecides);
            assert_eq!(profile.write_to_pty, WriteToPtyPermission::AlwaysAsk);
            assert_eq!(
                profile.ask_user_question,
                AskUserQuestionPermission::AlwaysAsk
            );
            assert_eq!(profile.run_agents, RunAgentsPermission::AlwaysAsk);
            assert_eq!(profile.computer_use, ComputerUsePermission::Never);
            assert!(profile.web_search_enabled);
            assert!(profile.command_allowlist.is_empty());
            assert_eq!(
                profile.command_denylist,
                AISettings::as_ref(ctx)
                    .agent_mode_command_execution_denylist
                    .value()
                    .clone(),
                "the default denylist is the legacy denylist setting"
            );
            assert_eq!(
                profile.command_denylist,
                AIExecutionProfile::default().command_denylist
            );
            assert!(profile.directory_allowlist.is_empty());
            assert!(profile.mcp_allowlist.is_empty());
            assert!(profile.mcp_denylist.is_empty());
            assert_eq!(profile.base_model, None);
            assert_eq!(profile.context_window_limit, None);
        });
    });
}

#[test]
fn offline_logged_out_profiles_are_created_edited_and_read_back_from_settings() {
    let _file_backed = FeatureFlag::FileBackedExecutionProfiles.override_enabled(true);
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        install_logged_out_singletons(&mut app);
        let model = new_profiles_model(&mut app);
        let default_id = ExecutionProfileId::default_profile();

        let created = model
            .update(&mut app, |model, ctx| model.create_profile(ctx))
            .expect("a profile is created offline");
        let stored = stored_profiles(&app);
        app.read(|ctx| {
            assert!(
                AISettings::as_ref(ctx)
                    .execution_profiles
                    .is_value_explicitly_set()
            );
        });
        assert_eq!(
            stored.profile_ids().cloned().collect::<Vec<_>>(),
            [default_id.clone(), created.clone()]
        );
        let fresh = stored.profile(&created).expect("the new profile is stored");
        assert_eq!(fresh.name, "");
        assert!(!fresh.is_default_profile);
        assert_eq!(fresh.execute_commands, ActionPermission::AlwaysAsk);

        let allowed = predicate("cargo test(\\s.*)?");
        let denied = predicate("git push(\\s.*)?");
        model.update(&mut app, |model, ctx| {
            model.set_profile_name(&created, "Native", ctx);
            model.set_execute_commands(&created, &ActionPermission::AlwaysAllow, ctx);
            model.set_apply_code_diffs(&created, &ActionPermission::AlwaysAsk, ctx);
            model.set_read_files(&created, &ActionPermission::AlwaysAllow, ctx);
            model.set_mcp_permissions(&created, &ActionPermission::AlwaysAsk, ctx);
            model.set_write_to_pty(&created, &WriteToPtyPermission::AskOnFirstWrite, ctx);
            model.add_to_command_allowlist(&created, &allowed, ctx);
            model.add_to_command_denylist(&created, &denied, ctx);
            model.set_execute_commands(&default_id, &ActionPermission::AgentDecides, ctx);
        });

        let stored = stored_profiles(&app);
        let edited = stored
            .profile(&created)
            .expect("the edited profile is stored");
        assert_eq!(edited.name, "Native");
        assert_eq!(edited.execute_commands, ActionPermission::AlwaysAllow);
        assert_eq!(edited.apply_code_diffs, ActionPermission::AlwaysAsk);
        assert_eq!(edited.read_files, ActionPermission::AlwaysAllow);
        assert_eq!(edited.mcp_permissions, ActionPermission::AlwaysAsk);
        assert_eq!(edited.write_to_pty, WriteToPtyPermission::AskOnFirstWrite);
        assert_eq!(edited.command_allowlist, [allowed]);
        assert_eq!(edited.command_denylist, [denied]);
        assert_eq!(
            stored
                .profile(&default_id)
                .map(|profile| profile.execute_commands),
            Some(ActionPermission::AgentDecides)
        );

        let pane = EntityId::new();
        model.update(&mut app, |model, ctx| {
            model.set_active_profile(pane, created.clone(), ctx);
        });
        assert_eq!(
            stored_profiles(&app),
            stored,
            "choosing a pane's profile writes nothing to settings"
        );
        model.read(&app, |model, ctx| {
            let active = model.active_profile(Some(pane), ctx);
            assert_eq!(active.id(), &created);
            assert_eq!(
                active.sync_id(),
                None,
                "the pane snapshot records the active profile by sync id, so it records none"
            );
        });

        app.read(|ctx| {
            let persisted = ExecutionProfiles::read_from_preferences(
                ExecutionProfiles::preferences_for_setting(ctx),
            )
            .expect("the collection is written to the preferences store");
            assert_eq!(persisted, stored);
        });
        assert_eq!(
            ExecutionProfilesConfig::from_file_value(&stored.to_file_value()),
            Some(stored.clone()),
            "the settings file form reads back unchanged"
        );

        let restarted = new_profiles_model(&mut app);
        restarted.read(&app, |model, ctx| {
            assert_eq!(
                model.get_all_profile_ids(),
                [default_id.clone(), created.clone()]
            );
            let reloaded = model
                .get_profile_by_id(&created, ctx)
                .expect("the restarted model reads the profile");
            assert_eq!(reloaded.data(), edited);
            assert_eq!(
                model.default_profile(ctx).data().execute_commands,
                ActionPermission::AgentDecides
            );
            assert_eq!(
                model.active_profile(Some(pane), ctx).id(),
                &default_id,
                "a pane's choice does not survive a restart"
            );
        });
    });
}
