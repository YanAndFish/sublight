//! The profiles page offline, as settings search sees it.

use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, ViewHandle};

use super::AgentProfilesPageView;
use crate::settings_view::settings_page::SettingsPageMeta as _;
use crate::workspace::view::tests::initialize_app;

fn add_page(app: &mut App) -> ViewHandle<AgentProfilesPageView> {
    app.add_window(WindowStyle::NotStealFocus, AgentProfilesPageView::new)
        .1
}

/// Whether settings search keeps the page for `query`.
fn matches(app: &mut App, page: &ViewHandle<AgentProfilesPageView>, query: &str) -> bool {
    page.update(app, |page, ctx| page.update_filter(query, ctx).is_truthy())
}

#[test]
fn offline_the_page_leaves_out_the_usage_summary() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(!matches(&mut app, &page, "usage limit"));
        // The query the "Manage AI Autonomy permissions" links open settings with.
        assert!(matches(&mut app, &page, "Autonomy"));
        assert!(matches(&mut app, &page, ""));
    })
}

#[test]
fn online_the_page_shows_the_usage_summary() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(matches(&mut app, &page, "usage limit"));
    })
}
