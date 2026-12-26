use std::path::Path;

use warp_core::channel::ChannelState;
use warp_core::paths::bundled_resources_dir;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::ColorScheme;
use warpui::assets::asset_cache::AssetSource;
use warpui::elements::{
    Align, CacheOption, ConstrainedBox, Container, CrossAxisAlignment, Element, Flex, Image,
    MainAxisAlignment, MouseStateHandle, ParentElement, Wrap,
};
use warpui::ui_components::components::UiComponent;
use warpui::{AppContext, Entity, TypedActionView, View, ViewContext, ViewHandle};

use super::SettingsSection;
use super::settings_page::{
    MatchData, PageType, SettingsPageEvent, SettingsPageMeta, SettingsPageViewHandle,
    SettingsWidget,
};
use crate::workspace::WorkspaceAction;

pub struct AboutPageView {
    page: PageType<Self>,
}

impl AboutPageView {
    pub fn new(_ctx: &mut ViewContext<AboutPageView>) -> Self {
        AboutPageView {
            page: PageType::new_monolith(AboutPageWidget::default(), None, false),
        }
    }
}

impl Entity for AboutPageView {
    type Event = SettingsPageEvent;
}
impl TypedActionView for AboutPageView {
    type Action = ();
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

#[derive(Default)]
struct AboutPageWidget {
    copy_version_button_mouse_state: MouseStateHandle,
    link_mouse_states: [MouseStateHandle; LINKS.len()],
}

impl SettingsWidget for AboutPageWidget {
    type View = AboutPageView;

    fn search_terms(&self) -> &str {
        concat!(
            "about ",
            warp_core::product_id!(),
            " version licenses third-party source releases"
        )
    }

    fn render(
        &self,
        _view: &AboutPageView,
        appearance: &Appearance,
        _app: &AppContext,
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
                    .with_max_width(480.)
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
