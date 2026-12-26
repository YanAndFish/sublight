use std::path::Path;

use settings::{Setting as _, ToggleableSetting as _};
use warp_core::channel::ChannelState;
use warp_core::offline::update_check_url;
use warp_core::paths::bundled_resources_dir;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::ColorScheme;
use warp_errors::report_if_error;
use warpui::assets::asset_cache::AssetSource;
use warpui::elements::{
    Align, CacheOption, ConstrainedBox, Container, CrossAxisAlignment, Element, Flex, Image,
    MainAxisAlignment, MouseStateHandle, ParentElement, Wrap,
};
use warpui::keymap::ContextPredicate;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::UiComponent;
use warpui::ui_components::switch::SwitchStateHandle;
use warpui::{
    Action, AppContext, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

use super::settings_page::{
    LocalOnlyIconState, MatchData, PageType, SettingsPageEvent, SettingsPageMeta,
    SettingsPageViewHandle, SettingsWidget, render_body_item,
};
use super::{SettingsAction, SettingsSection, ToggleSettingActionPair, ToggleState, flags};
use crate::sublight_update::{
    CHECK_FOR_UPDATES_LABEL, OPEN_RELEASE_PAGE_LABEL, Shown, UpdateCheck, UpdateSettings,
    newer_version_text,
};
use crate::workspace::WorkspaceAction;

const TEXT_MAX_WIDTH: f32 = 480.;

/// Registers the command palette entries that turn the daily update check on and off.
pub fn init_actions_from_parent_view<T: Action + Clone>(
    app: &mut AppContext,
    context: &ContextPredicate,
    builder: fn(SettingsAction) -> T,
) {
    if update_check_url().is_none() {
        return;
    }
    ToggleSettingActionPair::add_toggle_setting_action_pairs_as_bindings(
        vec![ToggleSettingActionPair::new(
            "automatic update checks",
            builder(SettingsAction::About(
                AboutPageAction::ToggleAutomaticUpdateChecks,
            )),
            context,
            flags::AUTOMATIC_UPDATE_CHECKS_FLAG,
        )],
        app,
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AboutPageAction {
    CheckForUpdates,
    ToggleAutomaticUpdateChecks,
}

pub struct AboutPageView {
    page: PageType<Self>,
}

impl AboutPageView {
    pub fn new(ctx: &mut ViewContext<AboutPageView>) -> Self {
        if let Some(update_check) = UpdateCheck::find(ctx) {
            ctx.observe(&update_check, |_, _, ctx| ctx.notify());
            ctx.observe(&UpdateSettings::handle(ctx), |_, _, ctx| ctx.notify());
        }
        AboutPageView {
            page: PageType::new_monolith(AboutPageWidget::default(), None, false),
        }
    }
}

impl Entity for AboutPageView {
    type Event = SettingsPageEvent;
}
impl TypedActionView for AboutPageView {
    type Action = AboutPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            AboutPageAction::CheckForUpdates => {
                if let Some(update_check) = UpdateCheck::find(ctx) {
                    update_check.update(ctx, |update_check, ctx| update_check.check_now(ctx));
                }
            }
            AboutPageAction::ToggleAutomaticUpdateChecks => {
                UpdateSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.check_automatically.toggle_and_save_value(ctx));
                });
            }
        }
    }
}

impl View for AboutPageView {
    fn ui_name() -> &'static str {
        "AboutPage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

struct AboutLink {
    label: &'static str,
    /// File in the app's resources directory to open in preference to `url`.
    bundled_file: Option<&'static str>,
    url: &'static str,
}

const LINKS: &[AboutLink] = &[
    AboutLink {
        label: "License",
        bundled_file: Some("LICENSE-AGPL.txt"),
        url: warp_core::brand::LICENSE_URL,
    },
    AboutLink {
        label: "Third-party licenses",
        bundled_file: Some("THIRD_PARTY_LICENSES.txt"),
        url: warp_core::brand::NOTICE_URL,
    },
    AboutLink {
        label: "Releases",
        bundled_file: None,
        url: warp_core::brand::RELEASES_URL,
    },
];

impl AboutLink {
    /// Returns the action that opens this link. Only packaged releases contain the bundled files,
    /// so anything but a regular, non-empty file in `resources_dir` falls back to `url`.
    fn open_action(&self, resources_dir: Option<&Path>) -> WorkspaceAction {
        self.bundled_file
            .and_then(|file_name| Some(resources_dir?.join(file_name)))
            .filter(|path| {
                path.symlink_metadata()
                    .is_ok_and(|file| file.is_file() && file.len() > 0)
            })
            .map_or_else(
                || WorkspaceAction::OpenLink(self.url.to_owned()),
                |path| WorkspaceAction::OpenFilePath { path },
            )
    }
}

/// What the page says about `update_check`, if anything.
fn update_status(update_check: &UpdateCheck) -> Option<String> {
    if update_check.is_answering_user() {
        return Some("Checking for updates...".to_owned());
    }
    match update_check.shown() {
        Shown::Nothing => None,
        Shown::UpToDate => Some("Up to date".to_owned()),
        Shown::Newer { version } => Some(newer_version_text(version)),
        Shown::Latest { version } => Some(format!("The latest release is {}", version.as_str())),
        Shown::Failed => Some("Could not check for updates".to_owned()),
    }
}

#[derive(Default)]
struct AboutPageWidget {
    copy_version_button_mouse_state: MouseStateHandle,
    check_button_mouse_state: MouseStateHandle,
    release_button_mouse_state: MouseStateHandle,
    automatic_update_checks_switch_state: SwitchStateHandle,
    link_mouse_states: [MouseStateHandle; LINKS.len()],
}

impl AboutPageWidget {
    /// The outcome of the last update check, the button that opens the newer release if there is
    /// one, the button that checks, and the switch of the daily check.
    fn render_updates(
        &self,
        update_check: &UpdateCheck,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let ui_builder = appearance.ui_builder();

        let button = |label: &str, mouse_state: &MouseStateHandle| {
            ui_builder
                .button(ButtonVariant::Secondary, mouse_state.clone())
                .with_text_label(label.to_owned())
        };
        let check_button = button(CHECK_FOR_UPDATES_LABEL, &self.check_button_mouse_state);
        let mut buttons = Flex::row().with_spacing(8.);
        if update_check.is_answering_user() {
            buttons.add_child(check_button.disabled().build().finish());
        } else {
            if let Shown::Newer { version } = update_check.shown() {
                let page_url = version.page_url();
                buttons.add_child(
                    button(OPEN_RELEASE_PAGE_LABEL, &self.release_button_mouse_state)
                        .build()
                        .on_click(move |ctx, _, _| {
                            ctx.dispatch_typed_action(WorkspaceAction::OpenLink(page_url.clone()));
                        })
                        .finish(),
                );
            }
            buttons.add_child(
                check_button
                    .build()
                    .on_click(|ctx, _, _| {
                        ctx.dispatch_typed_action(AboutPageAction::CheckForUpdates);
                    })
                    .finish(),
            );
        }

        let automatic_checks = render_body_item::<AboutPageAction>(
            "Check for updates automatically".to_owned(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            ui_builder
                .switch(self.automatic_update_checks_switch_state.clone())
                .check(*UpdateSettings::as_ref(app).check_automatically.value())
                .build()
                .on_click(|ctx, _, _| {
                    ctx.dispatch_typed_action(AboutPageAction::ToggleAutomaticUpdateChecks);
                })
                .finish(),
            Some(format!(
                "Once a day, {} asks GitHub whether a newer version exists. The request carries \
                 only the version you have. Nothing is downloaded or installed.",
                warp_core::brand::PRODUCT_NAME
            )),
        );

        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_children(update_status(update_check).map(|status| {
                ui_builder
                    .span(status)
                    .with_soft_wrap()
                    .build()
                    .with_margin_bottom(8.)
                    .finish()
            }))
            .with_child(buttons.finish())
            .with_child(
                ConstrainedBox::new(
                    Container::new(automatic_checks)
                        .with_margin_top(16.)
                        .finish(),
                )
                .with_max_width(TEXT_MAX_WIDTH)
                .finish(),
            )
            .finish()
    }
}

impl SettingsWidget for AboutPageWidget {
    type View = AboutPageView;

    fn search_terms(&self) -> &str {
        concat!(
            "about ",
            warp_core::product_id!(),
            " version licenses third-party source releases check for updates automatically"
        )
    }

    fn render(
        &self,
        _view: &AboutPageView,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let ui_builder = appearance.ui_builder();

        let image_path = if theme.inferred_color_scheme() == ColorScheme::LightOnDark {
            "bundled/svg/warp-logo-with-light-title.svg"
        } else {
            "bundled/svg/warp-logo-with-dark-title.svg"
        };

        let version = ChannelState::app_version().unwrap_or("v#.##.###");

        let version_text = ui_builder
            .span(version.to_string())
            .with_soft_wrap()
            .build()
            .with_margin_top(16.)
            .finish();

        let copy_version_icon = appearance
            .ui_builder()
            .copy_button(16., self.copy_version_button_mouse_state.clone())
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(WorkspaceAction::CopyVersion(version));
            })
            .finish();

        let version_row = Wrap::row()
            .with_main_axis_alignment(MainAxisAlignment::Center)
            .with_children([
                version_text,
                Container::new(copy_version_icon)
                    .with_margin_top(16.)
                    .with_padding_left(6.)
                    .finish(),
            ]);

        let links_row =
            Wrap::row()
                .with_main_axis_alignment(MainAxisAlignment::Center)
                .with_spacing(16.)
                .with_run_spacing(4.)
                .with_children(LINKS.iter().zip(&self.link_mouse_states).map(
                    |(link, mouse_state)| {
                        ui_builder
                            .link(
                                link.label.to_owned(),
                                None,
                                Some(Box::new(move |ctx| {
                                    ctx.dispatch_typed_action(
                                        link.open_action(bundled_resources_dir().as_deref()),
                                    );
                                })),
                                mouse_state.clone(),
                            )
                            .build()
                            .finish()
                    },
                ));

        Align::new(
            Flex::column()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(
                    ConstrainedBox::new(
                        Image::new(
                            AssetSource::Bundled { path: image_path },
                            CacheOption::BySize,
                        )
                        .finish(),
                    )
                    .with_max_height(100.)
                    .with_max_width(350.)
                    .finish(),
                )
                .with_child(version_row.finish())
                .with_children(UpdateCheck::find(app).map(|update_check| {
                    Container::new(self.render_updates(update_check.as_ref(app), appearance, app))
                        .with_margin_top(16.)
                        .finish()
                }))
                // Spans don't break on newlines, so each copyright holder gets its own line.
                .with_children(warp_core::brand::COPYRIGHT_NOTICE.lines().enumerate().map(
                    |(index, line)| {
                        ui_builder
                            .span(line)
                            .build()
                            .with_margin_top(if index == 0 { 16. } else { 4. })
                            .finish()
                    },
                ))
                .with_child(
                    ui_builder
                        .span(format!(
                            "Licensed under the GNU AGPL v3. Source code: {}",
                            warp_core::brand::REPOSITORY_URL
                        ))
                        .with_soft_wrap()
                        .build()
                        .with_margin_top(16.)
                        .finish(),
                )
                .with_child(
                    ConstrainedBox::new(
                        ui_builder
                            .span(warp_core::brand::NON_AFFILIATION_NOTICE)
                            .with_soft_wrap()
                            .build()
                            .with_margin_top(16.)
                            .finish(),
                    )
                    .with_max_width(TEXT_MAX_WIDTH)
                    .finish(),
                )
                .with_child(
                    Container::new(links_row.finish())
                        .with_margin_top(16.)
                        .finish(),
                )
                .finish(),
        )
        .finish()
    }
}

impl SettingsPageMeta for AboutPageView {
    fn section() -> SettingsSection {
        SettingsSection::About
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        true
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<AboutPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<AboutPageView>) -> Self {
        SettingsPageViewHandle::About(view_handle)
    }
}

#[cfg(test)]
#[path = "about_page_tests.rs"]
mod tests;
