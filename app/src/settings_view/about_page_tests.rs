use std::fs;

use itertools::Itertools as _;
use warp_core::offline::override_offline;
use warpui::App;
use warpui::keymap::DescriptionContext;
use warpui::platform::WindowStyle;

use super::*;
use crate::ai::blocklist::hooks::test_utils::settle;
use crate::offline_ui::test_util::move_to_an_undrawn_window;
use crate::settings_view::settings_page::search_terms_match;
use crate::sublight_update::test_util::{FakeGitHub, release_json};
use crate::test_util::settings::{
    initialize_history_persistence_for_tests, initialize_settings_for_tests,
};
use crate::workspace::Workspace;
use crate::workspace::view::tests::{initialize_app, mock_workspace};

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
    for query in [
        "license",
        "third-party licenses",
        "releases",
        "check for updates",
        "updates",
    ] {
        assert!(
            search_terms_match(widget.search_terms(), query),
            "searching settings for {query:?} should find the About page"
        );
    }
}

/// Shows the About page of an app with version `installed` that asks `github`.
fn show_page(
    app: &mut App,
    installed: Option<&'static str>,
    github: &FakeGitHub,
) -> ViewHandle<AboutPageView> {
    initialize_history_persistence_for_tests(app);
    ChannelState::set_app_version(installed);
    app.add_singleton_model(|_| Appearance::mock());
    app.add_singleton_model(|ctx| UpdateCheck::asking(github, ctx));
    app.add_window(WindowStyle::NotStealFocus, AboutPageView::new)
        .1
}

fn page_text(app: &App, page: &ViewHandle<AboutPageView>) -> String {
    page.read(app, |view, ctx| {
        AboutPageWidget::default()
            .render(view, Appearance::as_ref(ctx), ctx)
            .debug_text_content()
            .unwrap_or_default()
    })
}

fn assert_shows(text: &str, shown: &[&str], hidden: &[&str]) {
    for shown in shown {
        assert!(text.contains(shown), "{shown:?} should be in {text:?}");
    }
    for hidden in hidden {
        assert!(
            !text.contains(hidden),
            "{hidden:?} should not be in {text:?}"
        );
    }
}

/// The labels of the buttons about updates, which are one line of `text`.
fn update_buttons(text: &str) -> &str {
    text.lines()
        .find(|line| line.starts_with(OPEN_RELEASE_PAGE_LABEL) || *line == CHECK_FOR_UPDATES_LABEL)
        .unwrap_or_default()
}

#[test]
fn the_page_shows_each_outcome_of_a_check() {
    const INSTALLED: &str = "v0.2026.12.20.10.00.sublight_00";
    const NEWER: &str = "v0.2026.12.25.17.04.sublight_00";
    App::test((), |mut app| async move {
        let github = FakeGitHub::start();
        let page = show_page(&mut app, Some(INSTALLED), &github);
        let text = page_text(&app, &page);
        assert_shows(
            &text,
            &["Check for updates automatically"],
            &["Up to date", "is available", "Could not check"],
        );
        assert_eq!(update_buttons(&text), "Check for updates");

        for (status, body, shown, hidden, buttons) in [
            (
                500,
                String::new(),
                "Could not check for updates",
                "is available",
                "Check for updates",
            ),
            (
                200,
                release_json(INSTALLED),
                "Up to date",
                "Could not check",
                "Check for updates",
            ),
            (
                200,
                release_json(NEWER),
                "Version v0.2026.12.25.17.04.sublight_00 is available",
                "Up to date",
                "Open release page Check for updates",
            ),
            // A check that starts while a newer release is shown.
            (
                200,
                release_json(INSTALLED),
                "Up to date",
                "is available",
                "Check for updates",
            ),
        ] {
            page.update(&mut app, |view, ctx| {
                view.handle_action(&AboutPageAction::CheckForUpdates, ctx);
            });
            assert_shows(
                &page_text(&app, &page),
                &["Checking for updates..."],
                &["Open release page"],
            );
            github.answer(status, body);
            settle(&mut app, |app| {
                !page_text(app, &page).contains("Checking for updates...")
            })
            .await;
            let text = page_text(&app, &page);
            assert_shows(&text, &[shown], &[hidden]);
            assert_eq!(update_buttons(&text), buttons);
        }
    })
}

#[test]
fn the_page_is_redrawn_when_an_outcome_arrives() {
    App::test((), |mut app| async move {
        let github = FakeGitHub::start();
        let page = show_page(&mut app, None, &github);
        page.update(&mut app, |view, ctx| {
            view.handle_action(&AboutPageAction::CheckForUpdates, ctx);
        });
        let window = app.read(|ctx| page.window_id(ctx));
        let window = move_to_an_undrawn_window(&mut app, page.id(), window);
        assert!(!app.has_window_invalidations(window));

        github.answer(500, "");
        settle(&mut app, |app| {
            page_text(app, &page).contains("Could not check for updates")
        })
        .await;
        assert!(app.has_window_invalidations(window));
    })
}

#[test]
fn a_build_without_a_version_claims_nothing_about_being_newer() {
    App::test((), |mut app| async move {
        let github = FakeGitHub::start();
        let page = show_page(&mut app, None, &github);
        page.update(&mut app, |view, ctx| {
            view.handle_action(&AboutPageAction::CheckForUpdates, ctx);
        });
        github.answer_with_release("v0.2026.12.25.17.04.sublight_00");
        settle(&mut app, |app| {
            page_text(app, &page).contains("The latest release is v0.2026.12.25.17.04.sublight_00")
        })
        .await;
        let text = page_text(&app, &page);
        assert_shows(&text, &[], &["is available"]);
        assert_eq!(update_buttons(&text), "Check for updates");
    })
}

#[test]
fn the_switch_turns_the_daily_check_off_and_on() {
    App::test((), |mut app| async move {
        let github = FakeGitHub::start();
        let page = show_page(&mut app, None, &github);
        let is_on =
            |app: &App| app.read(|ctx| *UpdateSettings::as_ref(ctx).check_automatically.value());
        assert!(is_on(&app), "the daily check is on by default");
        for expected in [false, true] {
            page.update(&mut app, |view, ctx| {
                view.handle_action(&AboutPageAction::ToggleAutomaticUpdateChecks, ctx);
            });
            assert_eq!(is_on(&app), expected);
        }
    })
}

/// Where upstream's updater does the job, the page says nothing about updates.
#[test]
fn the_page_has_no_update_check_where_it_is_not_allowed() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_settings_for_tests(&mut app);
        app.add_singleton_model(|_| Appearance::mock());
        app.update(crate::sublight_update::register);
        let (_, page) = app.add_window(WindowStyle::NotStealFocus, AboutPageView::new);
        assert_shows(&page_text(&app, &page), &["Source code"], &["updates"]);
    })
}

/// The command palette entries about updates that `view` offers, in alphabetical order.
fn update_entries(app: &App, view: &ViewHandle<Workspace>) -> Vec<String> {
    app.read(|ctx| {
        ctx.key_bindings_for_view(view.window_id(ctx), view.id())
            .into_iter()
            .filter_map(|binding| binding.description)
            .map(|description| {
                description
                    .in_context(DescriptionContext::Default)
                    .to_owned()
            })
            .filter(|description| description.contains("Update"))
            .sorted()
            .collect()
    })
}

#[test]
fn the_palette_checks_and_turns_the_daily_check_the_other_way() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let workspace = mock_workspace(&mut app);

        for (automatic, toggle) in [
            (true, "Disable Automatic Update Checks"),
            (false, "Enable Automatic Update Checks"),
        ] {
            UpdateSettings::handle(&app).update(&mut app, |settings, ctx| {
                settings
                    .check_automatically
                    .set_value(automatic, ctx)
                    .expect("the setting is written");
            });
            assert_eq!(
                update_entries(&app, &workspace),
                ["Check for Updates", toggle]
            );
        }

        // What the last entry does.
        workspace.update(&mut app, |workspace, ctx| {
            let toggle = SettingsAction::About(AboutPageAction::ToggleAutomaticUpdateChecks);
            workspace.handle_action(&WorkspaceAction::DispatchToSettingsTab(toggle), ctx);
        });
        assert!(app.read(|ctx| *UpdateSettings::as_ref(ctx).check_automatically.value()));
    })
}

#[test]
fn the_palette_says_nothing_about_updates_where_the_check_is_not_allowed() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        let workspace = mock_workspace(&mut app);
        assert!(update_entries(&app, &workspace).is_empty());
    })
}
