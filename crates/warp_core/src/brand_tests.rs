use std::path::Path;

use super::*;

#[test]
fn app_id_round_trips_to_bundle_id() {
    assert_eq!(app_id().to_string(), BUNDLE_ID);
    let parsed = AppId::parse(BUNDLE_ID).expect("bundle ID should parse");
    assert_eq!(parsed.to_string(), app_id().to_string());
}

#[test]
fn macros_match_constants() {
    assert_eq!(product_name!(), PRODUCT_NAME);
    assert_eq!(product_id!(), PRODUCT_ID);
    assert_eq!(bundle_id!(), BUNDLE_ID);
    assert_eq!(PRODUCT_ID, PRODUCT_NAME.to_lowercase());
}

#[test]
fn derived_names() {
    assert_eq!(CONFIG_DIR_NAME, ".sublight");
    assert_eq!(LOG_FILE_NAME, "sublight.log");
    assert_eq!(CTL_COMMAND_NAME, "sublightctl");
    assert_eq!(tui_app_id().to_string(), "io.github.yanandfish.SublightTui");
}

#[test]
fn product_name_does_not_contain_upstream_brand() {
    for value in [
        PRODUCT_NAME,
        PRODUCT_ID,
        BUNDLE_ID,
        URL_SCHEME,
        TERM_PROGRAM,
    ] {
        assert!(
            !value.to_lowercase().contains("warp"),
            "{value} must not contain the upstream brand"
        );
    }
}

#[test]
fn links_point_into_the_repository() {
    assert_eq!(RELEASES_URL, format!("{REPOSITORY_URL}/releases"));
    let repository = REPOSITORY_URL
        .strip_prefix("https://github.com/")
        .expect("the repository should be on GitHub");
    assert_eq!(
        LATEST_RELEASE_API_URL,
        format!("https://api.github.com/repos/{repository}/releases/latest")
    );

    let repository_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for url in [LICENSE_URL, NOTICE_URL] {
        let file = url
            .strip_prefix(&format!("{REPOSITORY_URL}/blob/main/"))
            .unwrap_or_else(|| panic!("{url} should be a page of the repository"));
        assert!(
            repository_root.join(file).is_file(),
            "{url} should name a file in the repository"
        );
    }
}
