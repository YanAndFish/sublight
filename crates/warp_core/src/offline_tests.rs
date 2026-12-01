use url::Url;

use super::*;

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
fn enable_turns_on_offline_mode_and_forces_flags_off() {
    enable();
    assert!(is_offline());
    for flag in DISABLED_FEATURES {
        assert!(!flag.is_enabled(), "{flag:?} should be forced off");
    }
}
