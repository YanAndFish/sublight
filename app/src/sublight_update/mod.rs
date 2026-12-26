//! Tells the user that a newer release exists. It downloads and installs nothing: all it offers is
//! the release's page on GitHub, in the browser.
//!
//! The request it sends is the one that [`warp_core::offline::update_check_url`] allows. Without
//! that allowance [`UpdateCheck`] is not registered, and nothing here is reachable.

mod release;
mod settings;

use std::time::Duration;

use ::settings::Setting as _;
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use warp_core::channel::ChannelState;
use warp_core::offline::update_check_url;
use warpui::r#async::Timer;
use warpui::keymap::FixedBinding;
use warpui::{AppContext, Entity, ModelContext, ModelHandle, SingletonEntity, id};

pub(crate) use self::release::ReleaseVersion;
use self::release::{Endpoint, latest};
pub(crate) use self::settings::UpdateSettings;
use crate::util::bindings::BindingGroup;
use crate::view_components::{DismissibleToast, ToastLink};
use crate::workspace::{ToastStack, WorkspaceAction};

/// How often a running app looks whether today's check is still to be sent. The app may stay open
/// for days.
const DAILY_CHECK_POLL_INTERVAL: Duration = Duration::from_secs(60 * 60);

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

pub(crate) struct UpdateCheck {
    endpoint: Endpoint,
    in_flight: Option<CheckOrigin>,
    shown: Shown,
    /// Whether this launch has had its one notice of a newer version.
    notice_shown: bool,
}

impl Entity for UpdateCheck {
    type Event = ();
}

impl SingletonEntity for UpdateCheck {}

/// Registers [`UpdateCheck`] if this build may ask about releases.
pub(crate) fn register(ctx: &mut AppContext) {
    if let Some(endpoint) = Endpoint::allowed() {
        ctx.add_singleton_model(|_| UpdateCheck::new(endpoint));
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
    fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            in_flight: None,
            shown: Shown::Nothing,
            notice_shown: false,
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
        let settings = UpdateSettings::as_ref(ctx);
        if self.in_flight.is_some()
            || ChannelState::app_version().is_none()
            || !*settings.check_automatically.value()
            || *settings.last_automatic_check.value() == Some(today)
        {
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
            (Ok(latest), CheckOrigin::Manual) => self.shown = Shown::of(latest, installed),
            (Ok(latest), CheckOrigin::Daily) => {
                self.shown = Shown::of(latest, installed);
                self.show_notice(ctx);
            }
            (Err(error), CheckOrigin::Manual) => {
                log::warn!("Could not check for updates: {error:#}");
                self.shown = Shown::Failed;
            }
            (Err(error), CheckOrigin::Daily) => {
                log::warn!("The daily update check failed: {error:#}");
            }
        }
        ctx.notify();
    }

    /// Says in a window that a newer version exists, if one does and this launch has not said so.
    fn show_notice(&mut self, ctx: &mut ModelContext<Self>) {
        let Shown::Newer { version } = &self.shown else {
            return;
        };
        if self.notice_shown {
            return;
        }
        let windows = ctx.windows();
        let Some(window_id) = windows
            .active_window()
            .or_else(|| windows.ordered_window_ids().first().copied())
            .or_else(|| ctx.window_ids().next())
        else {
            return;
        };
        let toast = DismissibleToast::default(newer_version_text(version)).with_link(
            ToastLink::new(OPEN_RELEASE_PAGE_LABEL.to_owned())
                .with_onclick_action(WorkspaceAction::OpenLink(version.page_url())),
        );
        self.notice_shown = true;
        ToastStack::handle(ctx).update(ctx, |toasts, ctx| {
            toasts.add_persistent_toast(toast, window_id, ctx);
        });
    }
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

pub(crate) fn newer_version_text(version: &ReleaseVersion) -> String {
    format!("Version {} is available", version.as_str())
}

#[cfg(test)]
pub(crate) mod test_util;

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
