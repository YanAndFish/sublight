use std::fs;

use super::*;
use crate::settings_view::settings_page::search_terms_match;

fn open_action(label: &str, resources_dir: Option<&Path>) -> WorkspaceAction {
    LINKS
        .iter()
        .find(|link| link.label == label)
        .unwrap_or_else(|| panic!("the page should have a {label:?} link"))
        .open_action(resources_dir)
}

fn assert_opens_url(action: WorkspaceAction, expected: &str) {
    match action {
        WorkspaceAction::OpenLink(url) => assert_eq!(url, expected),
        other => panic!("expected {expected} to open, got {other:?}"),
    }
}

#[test]
fn license_links_open_the_bundled_files() {
    let resources_dir = tempfile::tempdir().unwrap();
    for (label, file_name) in [
        ("License", "LICENSE-AGPL"),
        ("Third-party licenses", "THIRD_PARTY_LICENSES.txt"),
    ] {
        let expected = resources_dir.path().join(file_name);
        fs::write(&expected, "license text").unwrap();

        match open_action(label, Some(resources_dir.path())) {
            WorkspaceAction::OpenFilePath { path } => assert_eq!(path, expected),
            other => panic!("expected {label:?} to open {expected:?}, got {other:?}"),
        }
    }
}

#[test]
fn license_links_open_the_repository_without_bundled_files() {
    let empty_dir = tempfile::tempdir().unwrap();
    for resources_dir in [None, Some(empty_dir.path())] {
        assert_opens_url(
            open_action("License", resources_dir),
            "https://github.com/YanAndFish/sublight/blob/main/LICENSE-AGPL",
        );
        assert_opens_url(
            open_action("Third-party licenses", resources_dir),
            "https://github.com/YanAndFish/sublight/blob/main/NOTICE",
        );
    }
}

#[test]
fn releases_link_opens_the_releases_page() {
    assert_opens_url(
        open_action("Releases", None),
        "https://github.com/YanAndFish/sublight/releases",
    );
}

#[test]
fn settings_search_finds_the_links() {
    let widget = AboutPageWidget::default();
    for query in ["license", "third-party licenses", "releases"] {
        assert!(
            search_terms_match(widget.search_terms(), query),
            "searching settings for {query:?} should find the About page"
        );
    }
}
