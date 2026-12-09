//! The profiles page offline: what settings search finds on it and what its profile card shows.

use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, View as _, ViewHandle};

use super::AgentProfilesPageView;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::settings_view::execution_profile_view::ExecutionProfileView;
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
        let _pricing = FeatureFlag::UsageBasedPricing.override_enabled(false);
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
        let _pricing = FeatureFlag::UsageBasedPricing.override_enabled(false);
        let _online = override_offline(false);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(matches(&mut app, &page, "usage limit"));
    })
}

#[test]
fn offline_the_page_is_not_found_by_the_mcp_rows_it_leaves_out() {
    App::test((), |mut app| async move {
        let _mcp = FeatureFlag::McpServer.override_enabled(true);
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(!matches(&mut app, &page, "mcp server"));
    })
}

#[test]
fn online_the_page_is_found_by_its_mcp_rows() {
    App::test((), |mut app| async move {
        let _mcp = FeatureFlag::McpServer.override_enabled(true);
        let _online = override_offline(false);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(matches(&mut app, &page, "mcp server"));
    })
}

#[test]
fn offline_the_page_is_not_found_by_the_planning_row_it_leaves_out() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(!matches(&mut app, &page, "planning"));
    })
}

#[test]
fn online_the_page_is_found_by_its_planning_row() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        assert!(matches(&mut app, &page, "planning"));
    })
}

const HIDDEN_CARD_ROWS: &[&str] = &[
    "Full terminal use:",
    "Interact with running commands:",
    "Run agents:",
    "MCP",
    "Call web tools:",
    "Auto-sync plans to Drive:",
];

const KEPT_CARD_ROWS: &[&str] = &[
    "Base model:",
    "Apply code diffs:",
    "Read files:",
    "Execute commands:",
    "Ask questions:",
];

/// The text of the default profile's summary card.
fn card_text(app: &mut App) -> String {
    let profile_id = app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .default_profile(ctx)
            .id()
            .clone()
    });
    let (_, card) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
        ExecutionProfileView::new(profile_id, ctx)
    });
    card.read(app, |card, ctx| card.render(ctx).debug_text_content())
        .unwrap_or_default()
}

#[test]
fn offline_the_summary_card_leaves_out_the_rows_the_local_agent_never_reads() {
    App::test((), |mut app| async move {
        let _web_tools = FeatureFlag::WebSearchUI.override_enabled(true);
        let _offline = override_offline(true);
        initialize_app(&mut app);

        let text = card_text(&mut app);
        for row in HIDDEN_CARD_ROWS {
            assert!(!text.contains(row), "{row} is shown offline:\n{text}");
        }
        for row in KEPT_CARD_ROWS {
            assert!(text.contains(row), "{row} is missing offline:\n{text}");
        }
    })
}

#[test]
fn online_the_summary_card_shows_every_row() {
    App::test((), |mut app| async move {
        let _web_tools = FeatureFlag::WebSearchUI.override_enabled(true);
        let _online = override_offline(false);
        initialize_app(&mut app);

        let text = card_text(&mut app);
        for row in HIDDEN_CARD_ROWS.iter().chain(KEPT_CARD_ROWS) {
            assert!(text.contains(row), "{row} is missing online:\n{text}");
        }
    })
}
