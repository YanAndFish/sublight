use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use ::settings::{PrivatePreferences, PublicPreferences, SettingsManager};
use warp_core::execution_mode::{AppExecutionMode, ExecutionMode};
use warp_core::offline::override_offline;
use warp_features::FeatureFlag;
use warpui::elements::Empty;
use warpui::platform::WindowStyle;
use warpui::windowing::WindowManager;
use warpui::{App, Element, TypedActionView, View, WindowId};
use warpui_extras::secure_storage;
use warpui_extras::user_preferences::UserPreferences as _;
use warpui_extras::user_preferences::in_memory::InMemoryPreferences;
use warpui_extras::user_preferences::toml_backed::TomlBackedUserPreferences;

use super::settings::{CheckForUpdatesAutomatically, LastAutomaticUpdateCheck};
use super::test_util::FakeGitHub;
use super::*;
use crate::ai::blocklist::hooks::test_utils::{let_background_work_settle, settle};
use crate::offline_ui::test_util::record_toasts;
use crate::settings_view::pane_manager::SettingsPaneManager;
use crate::settings_view::{SettingsSection, SettingsView};
use crate::test_util::settings::initialize_history_persistence_for_tests;
use crate::user_config::{WarpConfig, WarpConfigUpdateEvent};
use crate::view_components::DismissibleToastStack;
use crate::workspace::view::tests::{initialize_app, mock_workspace};
use crate::{GlobalResourceHandles, GlobalResourceHandlesProvider};

const INSTALLED: &str = "v0.2026.12.20.10.00.sublight_00";
const NEWER: &str = "v0.2026.12.25.17.04.sublight_00";
const EVEN_NEWER: &str = "v0.2026.12.26.08.00.sublight_00";

fn day(day_of_month: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day_of_month).unwrap()
}

fn newer(tag: &str) -> Shown {
    Shown::Newer {
        version: ReleaseVersion::from_tag(tag).unwrap(),
    }
}

struct Updates {
    github: FakeGitHub,
    check: ModelHandle<UpdateCheck>,
    /// The text of every toast since the launch, on screen or not.
    toasts: Rc<RefCell<Vec<String>>>,
}

impl Updates {
    /// An app that has just started with version `installed` and one window.
    fn launch(app: &mut App, installed: Option<&'static str>) -> Self {
        initialize_history_persistence_for_tests(app);
        let toasts = record_toasts(app);
        app.add_window(WindowStyle::NotStealFocus, |_| WorkspaceContext);
        Self::start(app, installed, toasts)
    }

    /// An app that has just started with version `installed` and no window. It shows its toasts in
    /// the windows that [`open_workspace`] opens.
    fn launch_without_window(app: &mut App, installed: &'static str) -> Self {
        initialize_app(app);
        Self::start(app, Some(installed), Rc::default())
    }

    /// An app that has just started with the settings file at `path`, the way `initialize_app`
    /// starts it.
    fn launch_with_settings_file(app: &mut App, path: &Path) -> Self {
        app.add_singleton_model(|ctx| AppExecutionMode::new(ExecutionMode::App, false, ctx));
        let (preferences, parse_error) = TomlBackedUserPreferences::new(path.to_owned());
        app.add_singleton_model(|_| PublicPreferences::new(Box::new(preferences)));
        app.add_singleton_model(|_| PrivatePreferences::new(Box::<InMemoryPreferences>::default()));
        app.add_singleton_model(|_| SettingsManager::default());
        app.add_singleton_model(WarpConfig::mock);
        app.update(|ctx| secure_storage::register_noop("test", ctx));
        let settings_file_error =
            app.update(|ctx| crate::settings::init(parse_error, ctx).settings_file_error);
        let handles = GlobalResourceHandles {
            settings_file_error,
            ..GlobalResourceHandles::mock(app)
        };
        app.add_singleton_model(|_| GlobalResourceHandlesProvider::new(handles));
        let toasts = record_toasts(app);
        Self::start(app, Some(INSTALLED), toasts)
    }

    fn start(
        app: &mut App,
        installed: Option<&'static str>,
        toasts: Rc<RefCell<Vec<String>>>,
    ) -> Self {
        ChannelState::set_app_version(installed);
        let github = FakeGitHub::start();
        let check = app.add_model(|ctx| UpdateCheck::asking(&github, ctx));
        Self {
            github,
            check,
            toasts,
        }
    }

    /// Starts the app again: only what is stored outlives this.
    fn relaunch(&mut self, app: &mut App) {
        UpdateSettings::handle(&*app).update(app, |settings, ctx| {
            settings.check_automatically = CheckForUpdatesAutomatically::new_from_storage(ctx);
            settings.last_automatic_check = LastAutomaticUpdateCheck::new_from_storage(ctx);
        });
        self.check = app.add_model(|ctx| UpdateCheck::asking(&self.github, ctx));
        self.toasts.borrow_mut().clear();
    }

    fn check_now(&self, app: &mut App) {
        self.check.update(app, |check, ctx| check.check_now(ctx));
    }

    fn check_daily(&self, app: &mut App, today: NaiveDate) {
        self.check
            .update(app, |check, ctx| check.check_daily(today, ctx));
    }

    fn in_flight(&self, app: &App) -> Option<CheckOrigin> {
        self.check.read(app, |check, _| check.in_flight)
    }

    fn shown(&self, app: &App) -> Shown {
        self.check.read(app, |check, _| check.shown.clone())
    }

    async fn finish(&self, app: &mut App) {
        settle(app, |app| self.in_flight(app).is_none()).await;
    }

    async fn finish_with_release(&self, app: &mut App, tag: &str) {
        self.github.answer_with_release(tag);
        self.finish(app).await;
    }

    /// Sends the check of `origin` and answers it with a release tagged `tag`.
    async fn find_release(&self, app: &mut App, origin: CheckOrigin, today: NaiveDate, tag: &str) {
        match origin {
            CheckOrigin::Daily => self.check_daily(app, today),
            CheckOrigin::Manual => self.check_now(app),
        }
        self.finish_with_release(app, tag).await;
    }

    async fn finish_with_failure(&self, app: &mut App) {
        self.github.answer(500, "");
        self.finish(app).await;
    }

    async fn requests_arrive(&self, app: &mut App, count: usize) {
        settle(app, |_| self.github.requests().len() == count).await;
    }

    /// Fails if a request beyond the first `count` was sent.
    async fn no_more_requests_than(&self, app: &mut App, count: usize) {
        let_background_work_settle(app).await;
        assert_eq!(self.github.requests().len(), count);
    }
}

/// A root view with nothing of the workspace but its keymap context.
struct WorkspaceContext;

impl Entity for WorkspaceContext {
    type Event = ();
}

impl View for WorkspaceContext {
    fn ui_name() -> &'static str {
        "Workspace"
    }

    fn render(&self, _: &AppContext) -> Box<dyn Element> {
        Empty::new().finish()
    }
}

impl TypedActionView for WorkspaceContext {
    type Action = ();
}

/// Opens a window with a workspace.
fn open_workspace(app: &mut App) -> WindowId {
    let workspace = mock_workspace(app);
    windows_changed(app);
    app.read(|ctx| workspace.window_id(ctx))
}

/// Tells the app that its windows changed, as the operating system does.
fn windows_changed(app: &mut App) {
    WindowManager::handle(&*app).update(app, |_, ctx| ctx.notify());
}

/// The text of the toasts on screen in `window`.
fn toasts_on_screen(app: &App, window: WindowId) -> String {
    app.read(|ctx| {
        ctx.views_of_type::<DismissibleToastStack<WorkspaceAction>>(window)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|stack| stack.as_ref(ctx).render(ctx).debug_text_content())
            .collect()
    })
}

/// Closes the toasts on screen in `window`, as the user does.
fn close_toasts(app: &mut App, window: WindowId) {
    app.update(|ctx| {
        for stack in ctx
            .views_of_type::<DismissibleToastStack<WorkspaceAction>>(window)
            .unwrap_or_default()
        {
            stack.update(ctx, |stack, ctx| stack.clear_toasts(ctx));
        }
    });
}

fn set_automatic(app: &mut App, automatic: bool) {
    UpdateSettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .check_automatically
            .set_value(automatic, ctx)
            .expect("the setting is written");
    });
}

// The edges of the state chart, in its order.

#[test]
fn asking_for_a_check_sends_it_and_shows_that_it_runs() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        assert_eq!(updates.shown(&app), Shown::Nothing);

        updates.check_now(&mut app);
        assert!(
            updates
                .check
                .read(&app, |check, _| check.is_answering_user())
        );
        updates.requests_arrive(&mut app, 1).await;
    })
}

#[test]
fn the_daily_check_is_sent_unseen() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));

        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), Some(CheckOrigin::Daily));
        assert!(
            !updates
                .check
                .read(&app, |check, _| check.is_answering_user())
        );
        assert_eq!(updates.shown(&app), Shown::Nothing);
        updates.requests_arrive(&mut app, 1).await;
    })
}

#[test]
fn a_check_the_user_asked_for_shows_its_failure() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_now(&mut app);
        updates.finish_with_failure(&mut app).await;
        assert_eq!(updates.shown(&app), Shown::Failed);
    })
}

#[test]
fn a_check_the_user_asked_for_shows_a_newer_release_without_a_notice() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, INSTALLED).await;
        updates.check_now(&mut app);
        updates.finish_with_release(&mut app, NEWER).await;
        assert_eq!(updates.shown(&app), newer(NEWER));
        assert!(updates.toasts.borrow().is_empty());
    })
}

#[test]
fn a_check_the_user_asked_for_shows_that_nothing_is_newer() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        for tag in [INSTALLED, "v0.2026.12.01.00.00.sublight_00", "nightly"] {
            updates.check_now(&mut app);
            updates.finish_with_release(&mut app, tag).await;
            assert_eq!(updates.shown(&app), Shown::UpToDate, "{tag}");
        }

        updates.check_now(&mut app);
        updates.github.answer(404, "");
        updates.finish(&mut app).await;
        assert_eq!(updates.shown(&app), Shown::UpToDate, "no release yet");
    })
}

#[test]
fn a_daily_check_that_finds_a_newer_release_shows_it_with_a_notice() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, NEWER).await;
        assert_eq!(updates.shown(&app), newer(NEWER));
        assert_eq!(
            *updates.toasts.borrow(),
            ["Version v0.2026.12.25.17.04.sublight_00 is available"]
        );
    })
}

#[test]
fn a_daily_check_that_finds_nothing_newer_says_so_on_the_page_only() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, INSTALLED).await;
        assert_eq!(updates.shown(&app), Shown::UpToDate);
        assert!(updates.toasts.borrow().is_empty());
    })
}

#[test]
fn a_daily_check_that_fails_keeps_what_was_shown() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(24));
        updates.finish_with_failure(&mut app).await;
        assert_eq!(updates.shown(&app), Shown::Nothing);

        updates.check_daily(&mut app, day(25));
        updates.finish_with_release(&mut app, NEWER).await;
        updates.check_daily(&mut app, day(26));
        updates.finish_with_failure(&mut app).await;
        assert_eq!(updates.shown(&app), newer(NEWER));
        updates.no_more_requests_than(&mut app, 3).await;
    })
}

#[test]
fn every_outcome_can_be_followed_by_another_check() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        let mut today = day(1);
        for outcome in [Shown::Failed, newer(NEWER), Shown::UpToDate] {
            let show_outcome = async |app: &mut App| {
                updates.check_now(app);
                match &outcome {
                    Shown::Failed => updates.finish_with_failure(app).await,
                    Shown::Newer { version } => {
                        updates.finish_with_release(app, version.as_str()).await;
                    }
                    Shown::UpToDate => updates.finish_with_release(app, INSTALLED).await,
                    Shown::Nothing | Shown::Latest { .. } => unreachable!(),
                }
                assert_eq!(updates.shown(app), outcome);
            };

            show_outcome(&mut app).await;
            updates.check_now(&mut app);
            assert_eq!(updates.in_flight(&app), Some(CheckOrigin::Manual));
            updates.finish_with_release(&mut app, EVEN_NEWER).await;
            assert_eq!(updates.shown(&app), newer(EVEN_NEWER));

            show_outcome(&mut app).await;
            today = today.succ_opt().unwrap();
            updates.check_daily(&mut app, today);
            assert_eq!(updates.in_flight(&app), Some(CheckOrigin::Daily));
            updates.finish_with_release(&mut app, EVEN_NEWER).await;
            assert_eq!(updates.shown(&app), newer(EVEN_NEWER));
        }
    })
}

// The two rules of the daily check.

#[test]
fn no_daily_check_is_sent_again_on_the_same_day() {
    App::test((), |mut app| async move {
        let mut updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(25));
        updates.finish_with_failure(&mut app).await;

        updates.check_daily(&mut app, day(25));
        assert_eq!(updates.in_flight(&app), None);
        updates.relaunch(&mut app);
        updates.check_daily(&mut app, day(25));
        assert_eq!(updates.in_flight(&app), None);
        updates.no_more_requests_than(&mut app, 1).await;

        updates.check_daily(&mut app, day(26));
        updates.requests_arrive(&mut app, 2).await;
    })
}

#[test]
fn no_daily_check_is_sent_while_the_switch_is_off() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        set_automatic(&mut app, false);
        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), None);
        updates.no_more_requests_than(&mut app, 0).await;

        // The user can still ask.
        updates.check_now(&mut app);
        updates.requests_arrive(&mut app, 1).await;
    })
}

/// Two instances can run at once, for example a release and a debug build.
#[test]
fn a_check_that_another_instance_sent_today_counts() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        app.update(|ctx| {
            let preferences = LastAutomaticUpdateCheck::preferences_for_setting(ctx);
            LastAutomaticUpdateCheck::write_to_preferences(&Some(day(26)), preferences)
                .expect("the date is stored");
        });
        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), None);
        updates.no_more_requests_than(&mut app, 0).await;

        updates.check_daily(&mut app, day(27));
        updates.requests_arrive(&mut app, 1).await;
    })
}

/// What `settings.toml` holds, and whether the daily check is sent then.
const SETTINGS_FILES: [(Option<&str>, bool); 20] = [
    // Nothing about the switch.
    (None, true),
    (Some(""), true),
    (Some("[updates]\n"), true),
    (Some("[elsewhere]\ncheck_automatically = false\n"), true),
    // On.
    (Some("[updates]\ncheck_automatically = true\n"), true),
    (Some("updates.check_automatically = true\n"), true),
    (Some("updates = { check_automatically = true }\n"), true),
    // On, and another setting has a value of the wrong type.
    (
        Some("[updates]\ncheck_automatically = true\n[appearance.text]\nfont_size = \"big\"\n"),
        true,
    ),
    // Off.
    (Some("[updates]\ncheck_automatically = false\n"), false),
    (Some("updates.check_automatically = false\n"), false),
    (Some("updates = { check_automatically = false }\n"), false),
    // Not a boolean.
    (Some("[updates]\ncheck_automatically = \"false\"\n"), false),
    (Some("[updates]\ncheck_automatically = \"true\"\n"), false),
    (Some("[updates]\ncheck_automatically = 0\n"), false),
    (Some("[updates]\ncheck_automatically = 2026-12-26\n"), false),
    (Some("[updates.check_automatically]\n"), false),
    (Some("updates = { check_automatically = \"no\" }\n"), false),
    // Not TOML.
    (Some("[updates]\ncheck_automatically = no\n"), false),
    (
        Some("[updates]\ncheck_automatically = false\n\n[appearance\n"),
        false,
    ),
    (
        Some("[updates]\ncheck_automatically = true\n\n[appearance\n"),
        false,
    ),
];

fn write_settings_file(path: &Path, contents: Option<&str>) {
    match contents {
        Some(contents) => std::fs::write(path, contents).expect("the settings file is written"),
        None => {
            // It may not exist yet.
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Changes the settings file of a running app, and tells the app so as its file watcher does.
fn edit_settings_file(app: &mut App, path: &Path, contents: Option<&str>) {
    write_settings_file(path, contents);
    WarpConfig::handle(&*app).update(app, |_, ctx| ctx.emit(WarpConfigUpdateEvent::Settings));
}

/// Asserts that today's check is sent exactly if `sent`, and otherwise once the file at `path`,
/// which holds `contents`, is repaired.
fn assert_daily_check(
    updates: &Updates,
    app: &mut App,
    path: &Path,
    contents: Option<&str>,
    sent: bool,
) {
    updates.check_daily(app, day(26));
    let expected = sent.then_some(CheckOrigin::Daily);
    assert_eq!(updates.in_flight(app), expected, "{contents:?}");
    if !sent {
        edit_settings_file(app, path, Some("[updates]\ncheck_automatically = true\n"));
        updates.check_daily(app, day(26));
        assert_eq!(
            updates.in_flight(app),
            Some(CheckOrigin::Daily),
            "repaired {contents:?}"
        );
    }
}

#[test]
fn the_settings_file_decides_whether_the_daily_check_is_sent() {
    for (contents, sent) in SETTINGS_FILES {
        App::test((), move |mut app| async move {
            let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.toml");
            write_settings_file(&path, contents);

            let updates = Updates::launch_with_settings_file(&mut app, &path);
            assert_daily_check(&updates, &mut app, &path, contents, sent);
        });
    }
}

#[test]
fn an_edit_of_the_settings_file_decides_about_the_next_daily_check() {
    for (contents, sent) in SETTINGS_FILES {
        App::test((), move |mut app| async move {
            let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.toml");
            write_settings_file(&path, Some("[updates]\ncheck_automatically = true\n"));
            let updates = Updates::launch_with_settings_file(&mut app, &path);

            edit_settings_file(&mut app, &path, contents);
            assert_daily_check(&updates, &mut app, &path, contents, sent);
        });
    }
}

#[test]
fn the_switch_leaves_a_settings_file_that_the_next_launch_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let contents = "# My settings\nupdates = { check_automatically = false }\n\n\
                    [appearance.text]\nfont_size = 20.0\n";
    write_settings_file(&path, Some(contents));

    let settings_file = path.clone();
    App::test((), move |mut app| async move {
        let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
        let _updates = Updates::launch_with_settings_file(&mut app, &settings_file);
        set_automatic(&mut app, true);
    });

    let (preferences, parse_error) = TomlBackedUserPreferences::new(path.clone());
    assert!(parse_error.is_none(), "{parse_error:?}");
    for (key, section, value) in [
        ("check_automatically", "updates", "true"),
        ("font_size", "appearance.text", "20.0"),
    ] {
        let read = preferences.read_value_with_hierarchy(key, Some(section));
        assert_eq!(read.unwrap().as_deref(), Some(value), "{key}");
    }

    App::test((), move |mut app| async move {
        let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
        let updates = Updates::launch_with_settings_file(&mut app, &path);
        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), Some(CheckOrigin::Daily));
    });
}

#[test]
fn an_unreadable_settings_file_does_not_stop_a_check_the_user_asked_for() {
    App::test((), |mut app| async move {
        let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        write_settings_file(&path, Some("[updates"));
        let updates = Updates::launch_with_settings_file(&mut app, &path);
        updates.check_now(&mut app);
        updates.requests_arrive(&mut app, 1).await;
    })
}

#[test]
fn an_app_left_open_keeps_looking_whether_a_check_is_due() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        set_automatic(&mut app, false);
        updates.check.update(&mut app, |check, ctx| {
            check.keep_checking_daily(Duration::from_millis(5), ctx);
        });
        updates.no_more_requests_than(&mut app, 0).await;

        set_automatic(&mut app, true);
        updates.requests_arrive(&mut app, 1).await;
        updates.finish_with_release(&mut app, INSTALLED).await;
        updates.no_more_requests_than(&mut app, 1).await;
    })
}

#[test]
fn a_running_check_is_the_only_one() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_now(&mut app);
        updates.check_now(&mut app);
        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), Some(CheckOrigin::Manual));
        updates.requests_arrive(&mut app, 1).await;
        updates.no_more_requests_than(&mut app, 1).await;

        updates.finish_with_failure(&mut app).await;
        updates.check_daily(&mut app, day(26));
        assert_eq!(
            updates.in_flight(&app),
            Some(CheckOrigin::Daily),
            "a check that was not sent does not count as today's"
        );
    })
}

/// The user asked, so the user is told, whoever started the check.
#[test]
fn asking_during_the_daily_check_makes_its_answer_the_users() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, Some(INSTALLED));
        updates.check_daily(&mut app, day(26));
        updates.requests_arrive(&mut app, 1).await;
        updates.check_now(&mut app);
        assert!(
            updates
                .check
                .read(&app, |check, _| check.is_answering_user())
        );

        updates.finish_with_failure(&mut app).await;
        assert_eq!(updates.shown(&app), Shown::Failed);
        updates.no_more_requests_than(&mut app, 1).await;
    })
}

#[test]
fn a_launch_shows_one_notice_of_a_release() {
    App::test((), |mut app| async move {
        let mut updates = Updates::launch(&mut app, Some(INSTALLED));
        for today in [day(24), day(25)] {
            updates.check_daily(&mut app, today);
            updates.finish_with_release(&mut app, NEWER).await;
        }
        assert_eq!(updates.toasts.borrow().len(), 1);

        updates.relaunch(&mut app);
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, NEWER).await;
        assert_eq!(updates.toasts.borrow().len(), 1);
    })
}

#[test]
fn a_notice_waits_for_a_window() {
    App::test((), |mut app| async move {
        let updates = Updates::launch_without_window(&mut app, INSTALLED);
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, NEWER).await;

        let window = open_workspace(&mut app);
        assert!(
            toasts_on_screen(&app, window).contains(&format!("Version {NEWER} is available")),
            "the first window shows the notice"
        );
        let window = open_workspace(&mut app);
        assert_eq!(toasts_on_screen(&app, window), "");
    })
}

#[test]
fn a_notice_that_waits_is_dropped_when_nothing_is_newer_any_more() {
    App::test((), |mut app| async move {
        let updates = Updates::launch_without_window(&mut app, INSTALLED);
        updates.check_daily(&mut app, day(25));
        updates.finish_with_release(&mut app, NEWER).await;
        updates.check_daily(&mut app, day(26));
        updates.finish_with_release(&mut app, INSTALLED).await;

        let window = open_workspace(&mut app);
        assert_eq!(toasts_on_screen(&app, window), "");

        // It was never shown, so this launch can still show it.
        updates.check_daily(&mut app, day(27));
        updates.finish_with_release(&mut app, NEWER).await;
        assert!(toasts_on_screen(&app, window).contains("is available"));
    })
}

#[test]
fn the_notice_stays_only_while_the_page_shows_its_version() {
    for (origin, release, notice) in [
        (CheckOrigin::Manual, Some(NEWER), Some(NEWER)),
        (CheckOrigin::Manual, Some(INSTALLED), None),
        (CheckOrigin::Manual, Some(EVEN_NEWER), None),
        (CheckOrigin::Manual, None, None),
        (CheckOrigin::Daily, Some(NEWER), Some(NEWER)),
        (CheckOrigin::Daily, Some(INSTALLED), None),
        (CheckOrigin::Daily, Some(EVEN_NEWER), Some(EVEN_NEWER)),
        // A daily check that fails keeps what the page shows.
        (CheckOrigin::Daily, None, Some(NEWER)),
    ] {
        App::test((), move |mut app| async move {
            let updates = Updates::launch_without_window(&mut app, INSTALLED);
            let window = open_workspace(&mut app);
            updates.check_daily(&mut app, day(25));
            updates.finish_with_release(&mut app, NEWER).await;
            assert!(toasts_on_screen(&app, window).contains(NEWER));

            match origin {
                CheckOrigin::Daily => updates.check_daily(&mut app, day(26)),
                CheckOrigin::Manual => updates.check_now(&mut app),
            }
            match release {
                Some(tag) => updates.finish_with_release(&mut app, tag).await,
                None => updates.finish_with_failure(&mut app).await,
            }
            windows_changed(&mut app);
            let on_screen = toasts_on_screen(&app, window);
            for tag in [NEWER, EVEN_NEWER] {
                assert_eq!(
                    on_screen.contains(tag),
                    notice == Some(tag),
                    "{origin:?} {release:?}: {on_screen:?}"
                );
            }
        });
    }
}

#[test]
fn a_still_newer_release_gets_its_notice_after_the_window_with_the_last_one_closed() {
    App::test((), |mut app| async move {
        let updates = Updates::launch_without_window(&mut app, INSTALLED);
        let window = open_workspace(&mut app);
        updates
            .find_release(&mut app, CheckOrigin::Daily, day(25), NEWER)
            .await;
        assert!(toasts_on_screen(&app, window).contains(NEWER));

        app.update(|ctx| ctx.simulate_window_closed(window));
        updates
            .find_release(&mut app, CheckOrigin::Daily, day(26), EVEN_NEWER)
            .await;
        let window = open_workspace(&mut app);
        let on_screen = toasts_on_screen(&app, window);
        assert!(on_screen.contains(EVEN_NEWER), "{on_screen:?}");
        assert!(!on_screen.contains(NEWER), "{on_screen:?}");
    })
}

#[test]
fn a_notice_the_user_closed_does_not_come_back() {
    App::test((), |mut app| async move {
        let updates = Updates::launch_without_window(&mut app, INSTALLED);
        let window = open_workspace(&mut app);
        updates
            .find_release(&mut app, CheckOrigin::Daily, day(25), NEWER)
            .await;
        assert!(toasts_on_screen(&app, window).contains(NEWER));

        close_toasts(&mut app, window);
        updates
            .find_release(&mut app, CheckOrigin::Daily, day(26), NEWER)
            .await;
        windows_changed(&mut app);
        assert_eq!(toasts_on_screen(&app, window), "");
    })
}

#[test]
fn a_launch_tells_of_every_newer_release_once() {
    use CheckOrigin::{Daily, Manual};

    for (checks, notices) in [
        (
            vec![(Daily, NEWER), (Daily, EVEN_NEWER), (Daily, EVEN_NEWER)],
            vec![NEWER, EVEN_NEWER],
        ),
        // The user saw the release on the page, but it had no notice yet.
        (
            vec![(Daily, NEWER), (Manual, EVEN_NEWER), (Daily, EVEN_NEWER)],
            vec![NEWER, EVEN_NEWER],
        ),
        // A release that was withdrawn on GitHub.
        (
            vec![(Daily, NEWER), (Daily, INSTALLED), (Daily, NEWER)],
            vec![NEWER],
        ),
        (
            vec![(Daily, NEWER), (Daily, INSTALLED), (Daily, EVEN_NEWER)],
            vec![NEWER, EVEN_NEWER],
        ),
        (
            vec![(Daily, NEWER), (Daily, EVEN_NEWER), (Daily, NEWER)],
            vec![NEWER, EVEN_NEWER],
        ),
        (
            vec![(Daily, EVEN_NEWER), (Daily, NEWER)],
            vec![EVEN_NEWER, NEWER],
        ),
    ] {
        App::test((), move |mut app| async move {
            let updates = Updates::launch(&mut app, Some(INSTALLED));
            let mut today = day(1);
            for (origin, tag) in &checks {
                updates.find_release(&mut app, *origin, today, tag).await;
                today = today.succ_opt().unwrap();
            }
            let expected: Vec<_> = notices
                .into_iter()
                .map(|tag| format!("Version {tag} is available"))
                .collect();
            assert_eq!(*updates.toasts.borrow(), expected, "{checks:?}");
        });
    }
}

#[test]
fn a_notice_that_waits_gives_way_to_a_still_newer_release() {
    for (origin, notice) in [
        (CheckOrigin::Daily, Some(EVEN_NEWER)),
        (CheckOrigin::Manual, None),
    ] {
        App::test((), move |mut app| async move {
            let updates = Updates::launch_without_window(&mut app, INSTALLED);
            updates
                .find_release(&mut app, CheckOrigin::Daily, day(25), NEWER)
                .await;
            updates
                .find_release(&mut app, origin, day(26), EVEN_NEWER)
                .await;

            let window = open_workspace(&mut app);
            let on_screen = toasts_on_screen(&app, window);
            for tag in [NEWER, EVEN_NEWER] {
                assert_eq!(
                    on_screen.contains(tag),
                    notice == Some(tag),
                    "{origin:?}: {on_screen:?}"
                );
            }
        });
    }
}

#[test]
fn a_build_without_a_version_only_tells_the_latest_release() {
    App::test((), |mut app| async move {
        let updates = Updates::launch(&mut app, None);
        updates.check_daily(&mut app, day(26));
        assert_eq!(updates.in_flight(&app), None);
        updates.no_more_requests_than(&mut app, 0).await;

        updates.check_now(&mut app);
        updates.finish_with_release(&mut app, NEWER).await;
        assert_eq!(
            updates.shown(&app),
            Shown::Latest {
                version: ReleaseVersion::from_tag(NEWER).unwrap()
            }
        );
    })
}

// How the app reaches the check.

#[test]
fn the_check_exists_only_where_it_is_allowed() {
    for offline in [true, false] {
        App::test((), move |mut app| async move {
            let _mode = override_offline(offline);
            initialize_history_persistence_for_tests(&mut app);
            app.update(|ctx| {
                register(ctx);
                assert_eq!(UpdateCheck::find(ctx).is_some(), offline);
            });
        });
    }
}

#[test]
fn the_palette_command_checks_and_opens_the_page_with_the_answer() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let github = FakeGitHub::start();
        app.add_singleton_model(|ctx| UpdateCheck::asking(&github, ctx));
        let workspace = mock_workspace(&mut app);

        workspace.update(&mut app, |workspace, ctx| {
            workspace.handle_action(&WorkspaceAction::CheckForUpdate, ctx);
        });
        settle(&mut app, |_| github.requests().len() == 1).await;
        app.read(|ctx| {
            let window_id = workspace.window_id(ctx);
            let settings = ctx
                .views_of_type::<SettingsView>(window_id)
                .and_then(|views| views.into_iter().next())
                .expect("the workspace has a settings view");
            assert_eq!(
                settings.as_ref(ctx).current_settings_section(),
                SettingsSection::About
            );
            assert!(
                SettingsPaneManager::as_ref(ctx)
                    .find_pane(window_id)
                    .is_some(),
                "the settings are open"
            );
        });
    })
}
