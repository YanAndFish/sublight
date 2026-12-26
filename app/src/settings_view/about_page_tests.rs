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
        ("License", "LICENSE-AGPL.txt"),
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
fn an_empty_bundled_file_opens_the_repository() {
    let resources_dir = tempfile::tempdir().unwrap();
    fs::write(resources_dir.path().join("LICENSE-AGPL.txt"), "").unwrap();
    assert_opens_url(
        open_action("License", Some(resources_dir.path())),
        "https://github.com/YanAndFish/sublight/blob/main/LICENSE-AGPL",
    );
}

/// macOS opens a link by what it points at, so the text extension of the link's own name does not
/// keep a linked script out of Terminal. The release script copies the files and links nothing.
#[cfg(unix)]
#[test]
fn a_linked_bundled_file_opens_the_repository() {
    let resources_dir = tempfile::tempdir().unwrap();
    let script = resources_dir.path().join("run.command");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    std::os::unix::fs::symlink(&script, resources_dir.path().join("LICENSE-AGPL.txt")).unwrap();
    assert_opens_url(
        open_action("License", Some(resources_dir.path())),
        "https://github.com/YanAndFish/sublight/blob/main/LICENSE-AGPL",
    );
}

/// macOS opens a file that has no extension by its mode. On a volume that stores no modes every
/// file is executable, and such a file opens in Terminal, which runs it.
#[test]
fn bundled_files_have_a_text_extension() {
    for file_name in LINKS.iter().filter_map(|link| link.bundled_file) {
        assert!(file_name.ends_with(".txt"), "{file_name}");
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
