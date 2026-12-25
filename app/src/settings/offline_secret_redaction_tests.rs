use secret_redaction::redact_secrets;
use settings::Setting as _;
use warp_core::offline::override_offline;
use warp_server_auth::auth_state::AuthStateProvider;
use warpui::{App, SingletonEntity as _};

use crate::cloud_object::model::persistence::CloudModel;
use crate::network::NetworkStatus;
use crate::server::cloud_objects::update_manager::UpdateManager;
use crate::server::sync_queue::SyncQueue;
use crate::settings::PrivacySettings;
use crate::terminal::CustomSecretRegexUpdater;
use crate::terminal::safe_mode_settings::{SafeModeSettings, get_secret_obfuscation_mode};
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspaces::team_tester::TeamTesterStatus;
use crate::workspaces::user_workspaces::UserWorkspaces;

const FAKE_KEY: &str = "sk-fake-offline-redaction-test-key";
const OUTPUT: &str = "OPENAI_API_KEY=sk-fake-offline-redaction-test-key\nHOST=10.0.0.1";

/// Starts the privacy settings the way the app does, for a user who has set none of them.
fn start_app(app: &mut App) {
    initialize_settings_for_tests(app);
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());
    app.add_singleton_model(SyncQueue::mock);
    app.add_singleton_model(|_| NetworkStatus::new());
    app.add_singleton_model(TeamTesterStatus::mock);
    app.add_singleton_model(UpdateManager::mock);
    app.add_singleton_model(CloudModel::mock);
    app.add_singleton_model(PrivacySettings::mock);
    app.add_singleton_model(UserWorkspaces::default_mock);
    app.add_singleton_model(CustomSecretRegexUpdater::new);
}

fn redacts_requests(app: &App) -> bool {
    app.read(|ctx| get_secret_obfuscation_mode(ctx).should_redact_secret())
}

fn redacted(text: &str) -> String {
    let mut text = text.to_owned();
    redact_secrets(&mut text);
    text
}

#[test]
fn offline_requests_are_redacted_by_default_and_keys_are_masked_but_not_addresses() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        start_app(&mut app);

        assert!(redacts_requests(&app));
        let sent = redacted(OUTPUT);
        assert!(!sent.contains(FAKE_KEY), "{sent}");
        assert!(sent.contains("OPENAI_API_KEY=*"), "{sent}");
        assert!(sent.contains("HOST=10.0.0.1"), "{sent}");
    });
}

#[test]
fn online_requests_are_not_redacted_by_default() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        start_app(&mut app);

        assert!(!redacts_requests(&app));
        assert_eq!(redacted(OUTPUT), OUTPUT);
    });
}

#[test]
fn turning_redaction_off_offline_holds() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        start_app(&mut app);

        SafeModeSettings::handle(&app)
            .update(&mut app, |settings, ctx| {
                settings.safe_mode_enabled.set_value(false, ctx)
            })
            .expect("the setting is written");

        assert!(!redacts_requests(&app));
    });
}
