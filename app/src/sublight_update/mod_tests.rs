use warp_core::offline::override_offline;
use warpui::elements::Empty;
use warpui::platform::WindowStyle;
use warpui::{App, Element, TypedActionView, View};

use super::settings::{CheckForUpdatesAutomatically, LastAutomaticUpdateCheck};
use super::test_util::FakeGitHub;
use super::*;
use crate::ai::blocklist::hooks::test_utils::{let_background_work_settle, settle};
use crate::offline_ui::test_util::record_toasts;
use crate::settings_view::pane_manager::SettingsPaneManager;
use crate::settings_view::{SettingsSection, SettingsView};
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspace::view::tests::{initialize_app, mock_workspace};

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
    toasts: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

impl Updates {
    /// An app that has just started with version `installed` and one window.
    fn launch(app: &mut App, installed: Option<&'static str>) -> Self {
        initialize_settings_for_tests(app);
        ChannelState::set_app_version(installed);
        let toasts = record_toasts(app);
        app.add_window(WindowStyle::NotStealFocus, |_| WorkspaceContext);
        let github = FakeGitHub::start();
        let check = app.add_model(|_| UpdateCheck::asking(&github));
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
        self.check = app.add_model(|_| UpdateCheck::asking(&self.github));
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
fn a_launch_shows_one_notice() {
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
            initialize_settings_for_tests(&mut app);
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
        app.add_singleton_model(|_| UpdateCheck::asking(&github));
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
