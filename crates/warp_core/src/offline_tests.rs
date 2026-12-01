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
fn disabled_features_have_no_duplicates() {
    let unique: std::collections::HashSet<_> = DISABLED_FEATURES.iter().collect();
    assert_eq!(unique.len(), DISABLED_FEATURES.len());
}
