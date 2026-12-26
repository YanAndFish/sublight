use std::collections::HashSet;
use std::thread;

use url::Url;

use super::*;

struct ResetFlagEnabled(FeatureFlag);

impl Drop for ResetFlagEnabled {
    fn drop(&mut self) {
        self.0.set_enabled(false);
    }
}

fn enable_globally(flag: FeatureFlag) -> ResetFlagEnabled {
    flag.set_enabled(true);
    ResetFlagEnabled(flag)
}

fn assert_loopback(url: &str) {
    let parsed = Url::parse(url).expect("offline URLs must parse");
    assert_eq!(
        parsed.host_str(),
        Some("127.0.0.1"),
        "{url} is not loopback"
    );
}

#[test]
fn offline_server_config_targets_only_loopback() {
    let config = WarpServerConfig::offline();
    assert_loopback(&config.server_root_url);
    assert_loopback(&config.rtc_server_url);
    assert!(config.prewarmed_sandbox_control_url.is_none());
    assert!(config.session_sharing_server_url.is_none());
    assert!(config.firebase_auth_api_key.is_empty());
    assert!(config.iap_config.is_none());
}

#[test]
fn offline_oz_config_targets_only_loopback() {
    let config = OzConfig::offline();
    assert_loopback(&config.oz_root_url);
    assert!(config.workload_audience_url.is_none());
}

#[test]
fn override_is_scoped_to_its_guard() {
    assert!(!is_offline());
    {
        let _offline = override_offline(true);
        assert!(is_offline());
        {
            let _online = override_offline(false);
            assert!(!is_offline());
        }
        assert!(is_offline());
    }
    assert!(!is_offline());
}

#[test]
fn the_all_threads_override_reaches_other_threads_until_it_is_dropped() {
    let on_another_thread = || thread::spawn(is_offline).join().unwrap();
    assert!(!on_another_thread());
    {
        let _offline = override_offline_on_all_threads(true);
        assert!(is_offline());
        assert!(on_another_thread());
        let overridden_there = thread::spawn(|| {
            let _online = override_offline(false);
            is_offline()
        });
        assert!(!overridden_there.join().unwrap());
    }
    assert!(!is_offline());
    assert!(!on_another_thread());
}

#[test]
fn disabled_features_have_no_duplicates() {
    let unique: HashSet<_> = DISABLED_FEATURES.iter().collect();
    assert_eq!(unique.len(), DISABLED_FEATURES.len());
}

#[test]
fn override_offline_true_disables_offline_features_and_restores_on_drop() {
    let _changelog = enable_globally(FeatureFlag::Changelog);
    let _debug = enable_globally(FeatureFlag::DebugMode);
    assert!(FeatureFlag::Changelog.is_enabled());
    assert!(FeatureFlag::DebugMode.is_enabled());

    {
        let _offline = override_offline(true);
        assert!(!FeatureFlag::Changelog.is_enabled());
        assert!(FeatureFlag::DebugMode.is_enabled());

        let other_thread_enabled = thread::spawn(|| FeatureFlag::Changelog.is_enabled())
            .join()
            .unwrap();
        assert!(other_thread_enabled);
    }

    assert!(FeatureFlag::Changelog.is_enabled());
}

#[test]
fn override_enabled_wins_over_override_offline() {
    let _offline = override_offline(true);
    assert!(!FeatureFlag::Autoupdate.is_enabled());

    {
        let _enabled = FeatureFlag::Autoupdate.override_enabled(true);
        assert!(FeatureFlag::Autoupdate.is_enabled());
    }

    assert!(!FeatureFlag::Autoupdate.is_enabled());
}

#[test]
fn nested_override_offline_syncs_disabled_features() {
    let _crash_reporting = enable_globally(FeatureFlag::CrashReporting);
    assert!(FeatureFlag::CrashReporting.is_enabled());

    {
        let _offline = override_offline(true);
        assert!(!FeatureFlag::CrashReporting.is_enabled());
        {
            let _online = override_offline(false);
            assert!(FeatureFlag::CrashReporting.is_enabled());
        }
        assert!(!FeatureFlag::CrashReporting.is_enabled());
    }

    assert!(FeatureFlag::CrashReporting.is_enabled());
}

#[test]
fn override_offline_false_unforces_disabled_features_on_current_thread_only() {
    // Dedicated flags that no other test in this crate touches, since `force_disable` is
    // process-wide.
    let disabled_flag = FeatureFlag::OzChangelogUpdates;
    let unrelated_flag = FeatureFlag::WelcomeTips;
    let _enable_disabled = enable_globally(disabled_flag);
    let _enable_unrelated = enable_globally(unrelated_flag);
    FeatureFlag::force_disable(&[disabled_flag, unrelated_flag]);

    assert!(!disabled_flag.is_enabled());
    assert!(!unrelated_flag.is_enabled());

    {
        let _online = override_offline(false);
        assert!(disabled_flag.is_enabled());
        assert!(!unrelated_flag.is_enabled());

        let other_thread_enabled = thread::spawn(move || disabled_flag.is_enabled())
            .join()
            .unwrap();
        assert!(!other_thread_enabled);
    }

    assert!(!disabled_flag.is_enabled());
}

/// No pane can choose an execution profile offline, so the profiles page offers no "Add Profile".
#[test]
fn offline_adding_execution_profiles_is_off() {
    let _multi_profile = enable_globally(FeatureFlag::MultiProfile);
    assert!(FeatureFlag::MultiProfile.is_enabled());
    let _offline = override_offline(true);
    assert!(!FeatureFlag::MultiProfile.is_enabled());
}

/// The app decides per pane whether to offer resuming a conversation: the harness resumes one.
#[test]
fn offline_resuming_a_conversation_stays_on() {
    let _resume = enable_globally(FeatureFlag::AIResumeButton);
    let _offline = override_offline(true);
    assert!(FeatureFlag::AIResumeButton.is_enabled());
}

/// An editor selection goes to the agent as `path:start-end` text, which either engine takes.
#[test]
fn offline_editor_selections_as_context_stay_on() {
    let _selection = enable_globally(FeatureFlag::SelectionAsContext);
    let _offline = override_offline(true);
    assert!(FeatureFlag::SelectionAsContext.is_enabled());
}

/// Routers pick a model on the server, so the harness cannot serve one; offline the model picker
/// must not offer them.
#[test]
fn offline_custom_model_routers_are_off() {
    let _routers = enable_globally(FeatureFlag::CustomModelRouters);
    let _offline = override_offline(true);
    assert!(!FeatureFlag::CustomModelRouters.is_enabled());
}

/// Neither the harness nor the external agent is handed a computer use tool, so the profile card
/// and editor must offer no computer use rows offline, whatever the channel enables.
#[test]
fn offline_local_computer_use_is_off() {
    let _computer_use = enable_globally(FeatureFlag::LocalComputerUse);
    let _offline = override_offline(true);
    assert!(!FeatureFlag::LocalComputerUse.is_enabled());
}

/// The hidden subcommand that serves computer use over MCP must refuse offline, whatever the
/// build's default features enable.
#[test]
fn offline_computer_use_mcp_is_off() {
    let _computer_use_mcp = enable_globally(FeatureFlag::ComputerUseMcp);
    let _offline = override_offline(true);
    assert!(!FeatureFlag::ComputerUseMcp.is_enabled());
}

/// The banner announces that the upstream company collects AI analytics, which this build does not
/// send, so it must not show whatever the build's features enable.
#[test]
fn offline_ai_analytics_banner_is_off() {
    let _banner = enable_globally(FeatureFlag::GlobalAIAnalyticsBanner);
    let _offline = override_offline(true);
    assert!(!FeatureFlag::GlobalAIAnalyticsBanner.is_enabled());
}

/// The app group belongs to the upstream vendor. Offline, the lookup must not even run: its probe
/// creates a file in their container.
#[test]
fn offline_the_app_group_container_is_not_looked_up() {
    let _offline = override_offline(true);
    let mut looked_up = false;
    let container = app_group_container(|| {
        looked_up = true;
        Some(PathBuf::from("/upstream/group/container"))
    });
    assert_eq!(container, None);
    assert!(!looked_up);
}

#[test]
fn online_the_app_group_container_is_what_the_lookup_finds() {
    let _online = override_offline(false);
    let found = Some(PathBuf::from("/upstream/group/container"));
    assert_eq!(app_group_container(|| found.clone()), found);
}

/// The update check is the only request the build sends on its own, so its address is spelled out
/// here: changing where it goes has to be a decision.
#[test]
fn offline_the_update_check_asks_github() {
    let _offline = override_offline(true);
    assert_eq!(
        update_check_url(),
        Some("https://api.github.com/repos/YanAndFish/sublight/releases/latest")
    );
}

#[test]
fn online_there_is_no_update_check_address() {
    let _online = override_offline(false);
    assert_eq!(update_check_url(), None);
}

#[test]
fn offline_the_agent_analytics_experiment_is_off() {
    let _agent_mode = enable_globally(FeatureFlag::AgentModeAnalytics);
    let _offline = override_offline(true);
    assert!(!FeatureFlag::AgentModeAnalytics.is_enabled());
}

/// With this flag off a block keeps only the last 50 rows of its output, and the correction
/// suggested after a failed command is lost when the error scrolled out of them.
#[test]
fn offline_the_output_kept_for_command_corrections_is_not_cut() {
    let _collection = enable_globally(FeatureFlag::GlobalAIAnalyticsCollection);
    let _offline = override_offline(true);
    assert!(FeatureFlag::GlobalAIAnalyticsCollection.is_enabled());
}
