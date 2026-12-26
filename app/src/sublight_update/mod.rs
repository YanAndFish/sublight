//! Tells the user that a newer release exists. It downloads and installs nothing: all it offers is
//! the release's page on GitHub, in the browser.
//!
//! The request it sends is the one that [`warp_core::offline::update_check_url`] allows. Without
//! that allowance [`UpdateCheck`] is not registered, and nothing here is reachable.

mod release;
mod settings;

use std::mem;
use std::time::Duration;

use ::settings::Setting as _;
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use warp_core::channel::ChannelState;
use warp_core::offline::update_check_url;
use warpui::r#async::Timer;
use warpui::keymap::FixedBinding;
use warpui::windowing::WindowManager;
use warpui::{AppContext, Entity, ModelContext, ModelHandle, SingletonEntity, WindowId, id};

pub(crate) use self::release::ReleaseVersion;
use self::release::{Endpoint, latest};
pub(crate) use self::settings::UpdateSettings;
use self::settings::{CheckForUpdatesAutomatically, LastAutomaticUpdateCheck};
use crate::GlobalResourceHandlesProvider;
use crate::settings::SettingsFileError;
use crate::user_config::{WarpConfig, WarpConfigUpdateEvent};
use crate::util::bindings::BindingGroup;
use crate::view_components::{DismissibleToast, ToastLink};
use crate::workspace::{ToastStack, WorkspaceAction};

/// How often a running app looks whether today's check is still to be sent. The app may stay open
/// for days.
const DAILY_CHECK_POLL_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Finds the notice of a newer version among the toasts.
const NOTICE_ID: &str = "newer_version";

/// The label of everything that opens [`ReleaseVersion::page_url`].
pub(crate) const OPEN_RELEASE_PAGE_LABEL: &str = "Open release page";

/// The label of everything that starts a check.
pub(crate) const CHECK_FOR_UPDATES_LABEL: &str = "Check for updates";

/// Who is waiting for the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckOrigin {
    Daily,
    Manual,
}

/// The outcome the user is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    Nothing,
    UpToDate,
    Newer {
        version: ReleaseVersion,
    },
    /// The latest release, told to a build that has no version of its own to compare it with.
    Latest {
        version: ReleaseVersion,
    },
    Failed,
}

/// The notice of the newer version in [`UpdateCheck::shown`]. Only a daily check brings it.
enum Notice {
    NotDue,
    /// Waits for a window to be shown in.
    Due {
        version: ReleaseVersion,
    },
    /// The user may have closed it since.
    Given {
        window_id: WindowId,
    },
}

pub(crate) struct UpdateCheck {
    endpoint: Endpoint,
    in_flight: Option<CheckOrigin>,
    shown: Shown,
    /// Why the settings file does not tell whether the user turned the daily check off. The value of
    /// the setting is then a fallback, which may be "on".
    switch_unreadable: Option<SettingsFileError>,
    /// The day of the last warning about [`Self::switch_unreadable`].
    held_back_on: Option<NaiveDate>,
    notice: Notice,
    /// The versions that this launch gave a notice of. Each gets at most one.
    told: Vec<ReleaseVersion>,
}

impl Entity for UpdateCheck {
    type Event = ();
}

impl SingletonEntity for UpdateCheck {}

/// Registers [`UpdateCheck`] if this build may ask about releases.
pub(crate) fn register(ctx: &mut AppContext) {
    if let Some(endpoint) = Endpoint::allowed() {
        ctx.add_singleton_model(|ctx| UpdateCheck::new(endpoint, ctx));
    }
}

/// Registers the command palette entry that checks now. The settings page registers those of the
/// automatic check.
pub(crate) fn init(app: &mut AppContext) {
    if update_check_url().is_none() {
        return;
    }
    app.register_fixed_bindings([FixedBinding::empty(
        CHECK_FOR_UPDATES_LABEL,
        WorkspaceAction::CheckForUpdate,
        id!("Workspace"),
    )
    .with_group(BindingGroup::AutoUpdate.as_str())]);
}

/// Sends the daily checks for as long as the app runs, starting with today's.
pub(crate) fn start_daily_checks(ctx: &mut AppContext) {
    if let Some(update_check) = UpdateCheck::find(ctx) {
        update_check.update(ctx, |update_check, ctx| {
            update_check.keep_checking_daily(DAILY_CHECK_POLL_INTERVAL, ctx);
        });
    }
}

impl UpdateCheck {
    fn new(endpoint: Endpoint, ctx: &mut ModelContext<Self>) -> Self {
        let switch_unreadable = GlobalResourceHandlesProvider::as_ref(ctx)
            .get()
            .settings_file_error
            .clone()
            .filter(hides_switch);
        ctx.subscribe_to_model(
            &WarpConfig::handle(ctx),
            |update_check, _, event, _| match event {
                WarpConfigUpdateEvent::SettingsErrors(error) => {
                    update_check.switch_unreadable = Some(error.clone()).filter(hides_switch);
                }
                WarpConfigUpdateEvent::SettingsErrorsCleared => {
                    update_check.switch_unreadable = None;
                }
                WarpConfigUpdateEvent::Themes
                | WarpConfigUpdateEvent::LocalUserWorkflows
                | WarpConfigUpdateEvent::LaunchConfigs
                | WarpConfigUpdateEvent::TabConfigs
                | WarpConfigUpdateEvent::TabConfigErrors(_)
                | WarpConfigUpdateEvent::ModelConfigs
                | WarpConfigUpdateEvent::ModelConfigErrors(_)
                | WarpConfigUpdateEvent::Settings => {}
            },
        );
        ctx.observe(&WindowManager::handle(ctx), |update_check, _, ctx| {
            update_check.give_due_notice(ctx);
        });
        Self {
            endpoint,
            in_flight: None,
            shown: Shown::Nothing,
            switch_unreadable,
            held_back_on: None,
            notice: Notice::NotDue,
            told: Vec::new(),
        }
    }

    /// The app's one check, or `None` in a build that may not ask about releases.
    pub(crate) fn find(ctx: &AppContext) -> Option<ModelHandle<Self>> {
        ctx.has_singleton_model::<Self>().then(|| Self::handle(ctx))
    }

    pub(crate) fn shown(&self) -> &Shown {
        &self.shown
    }

    /// Whether a check the user asked for is running. A daily check runs unseen.
    pub(crate) fn is_answering_user(&self) -> bool {
        self.in_flight == Some(CheckOrigin::Manual)
    }

    /// Checks because the user asked. If a check is already running, its answer is theirs.
    pub(crate) fn check_now(&mut self, ctx: &mut ModelContext<Self>) {
        if self.in_flight.replace(CheckOrigin::Manual).is_none() {
            self.send(ctx);
        }
        ctx.notify();
    }

    fn keep_checking_daily(&mut self, poll_interval: Duration, ctx: &mut ModelContext<Self>) {
        self.check_daily(Utc::now().date_naive(), ctx);
        ctx.spawn(Timer::after(poll_interval), move |update_check, _, ctx| {
            update_check.keep_checking_daily(poll_interval, ctx);
        });
    }

    fn check_daily(&mut self, today: NaiveDate, ctx: &mut ModelContext<Self>) {
        // Read again, because another instance may have checked since this one started.
        let last_check = LastAutomaticUpdateCheck::read_from_preferences(
            LastAutomaticUpdateCheck::preferences_for_setting(ctx),
        );
        if self.in_flight.is_some()
            || ChannelState::app_version().is_none()
            || !*UpdateSettings::as_ref(ctx).check_automatically.value()
            || last_check.flatten() == Some(today)
        {
            return;
        }
        if let Some(error) = &self.switch_unreadable {
            if self.held_back_on.replace(today) != Some(today) {
                log::warn!(
                    "Holding back the daily update check, the user may have turned it off: {error}"
                );
            }
            return;
        }
        // Recorded before the request, so that a check that fails is not repeated all day. A date
        // that cannot be stored would have every launch send one.
        let recorded = UpdateSettings::handle(ctx).update(ctx, |settings, ctx| {
            settings.last_automatic_check.set_value(Some(today), ctx)
        });
        if let Err(error) = recorded {
            log::warn!("Skipping the daily update check, its date cannot be stored: {error:#}");
            return;
        }
        self.in_flight = Some(CheckOrigin::Daily);
        self.send(ctx);
    }

    fn send(&mut self, ctx: &mut ModelContext<Self>) {
        let installed = ChannelState::app_version();
        ctx.spawn(
            latest(self.endpoint.clone(), installed),
            move |update_check, answer, ctx| update_check.receive(answer, installed, ctx),
        );
    }

    fn receive(
        &mut self,
        answer: Result<Option<ReleaseVersion>>,
        installed: Option<&str>,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(origin) = self.in_flight.take() else {
            return;
        };
        match (answer, origin) {
            (Ok(latest), CheckOrigin::Manual) => self.show(Shown::of(latest, installed), ctx),
            (Ok(latest), CheckOrigin::Daily) => {
                self.show(Shown::of(latest, installed), ctx);
                if let Shown::Newer { version } = &self.shown
                    && !self.told.contains(version)
                {
                    self.notice = Notice::Due {
                        version: version.clone(),
                    };
                    self.give_due_notice(ctx);
                }
            }
            (Err(error), CheckOrigin::Manual) => {
                log::warn!("Could not check for updates: {error:#}");
                self.show(Shown::Failed, ctx);
            }
            (Err(error), CheckOrigin::Daily) => {
                log::warn!("The daily update check failed: {error:#}");
            }
        }
        ctx.notify();
    }

    /// Changes [`Self::shown`], and withdraws the notice of what it told before.
    fn show(&mut self, shown: Shown, ctx: &mut ModelContext<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        match mem::replace(&mut self.notice, Notice::NotDue) {
            Notice::Given { window_id } => {
                ToastStack::handle(ctx).update(ctx, |toasts, ctx| {
                    toasts.remove_toast_by_identifier(NOTICE_ID.to_owned(), window_id, ctx);
                });
            }
            Notice::NotDue | Notice::Due { .. } => {}
        }
    }

    /// Shows the notice that is due, if there is a window for it.
    fn give_due_notice(&mut self, ctx: &mut ModelContext<Self>) {
        let version = match &self.notice {
            Notice::Due { version } => version.clone(),
            Notice::NotDue | Notice::Given { .. } => return,
        };
        let Some(window_id) = window_for_notice(ctx) else {
            return;
        };
        let toast = DismissibleToast::default(newer_version_text(&version))
            .with_object_id(NOTICE_ID.to_owned())
            .with_link(
                ToastLink::new(OPEN_RELEASE_PAGE_LABEL.to_owned())
                    .with_onclick_action(WorkspaceAction::OpenLink(version.page_url())),
            );
        self.notice = Notice::Given { window_id };
        self.told.push(version);
        ToastStack::handle(ctx).update(ctx, |toasts, ctx| {
            toasts.add_persistent_toast(toast, window_id, ctx);
        });
    }
}

/// The window the user looks at, or else any window.
fn window_for_notice(ctx: &AppContext) -> Option<WindowId> {
    let windows = ctx.windows();
    windows
        .active_window()
        .or_else(|| windows.ordered_window_ids().first().copied())
        .or_else(|| ctx.window_ids().next())
}

impl Shown {
    fn of(latest: Option<ReleaseVersion>, installed: Option<&str>) -> Self {
        match (latest, installed) {
            (None, _) => Self::UpToDate,
            (Some(version), None) => Self::Latest { version },
            (Some(version), Some(installed)) if version.is_newer_than(installed) => {
                Self::Newer { version }
            }
            (Some(_), Some(_)) => Self::UpToDate,
        }
    }
}

/// Whether `error` keeps the app from knowing what the settings file says about the daily check.
fn hides_switch(error: &SettingsFileError) -> bool {
    match error {
        SettingsFileError::FileParseFailed(_) => true,
        SettingsFileError::InvalidSettings(keys) => keys
            .iter()
            .any(|key| key == CheckForUpdatesAutomatically::toml_key()),
    }
}

pub(crate) fn newer_version_text(version: &ReleaseVersion) -> String {
    format!("Version {} is available", version.as_str())
}

#[cfg(test)]
pub(crate) mod test_util;

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
