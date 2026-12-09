//! The profiles page offline: what settings search finds on it, which profiles it lists and what
//! their cards show.

use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, View as _, ViewHandle};

use super::AgentProfilesPageView;
use crate::ai::execution_profiles::AskUserQuestionPermission;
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

/// Stores asking unless auto-approve is on as the default profile's choice for questions.
fn ask_unless_auto_approve(app: &mut App) {
    AIExecutionProfilesModel::handle(app).update(app, |profiles, ctx| {
        let profile_id = profiles.default_profile_id();
        profiles.set_ask_user_question(
            &profile_id,
            AskUserQuestionPermission::AskExceptInAutoApprove,
            ctx,
        );
    });
}

#[test]
fn offline_the_summary_card_shows_asking_unless_auto_approve_as_always_asking() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        ask_unless_auto_approve(&mut app);

        let text = card_text(&mut app);
        assert!(!text.contains("Ask unless auto-approve"), "{text}");
        assert!(text.contains("Ask questions:"), "{text}");
    })
}

#[test]
fn online_the_summary_card_shows_asking_unless_auto_approve() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        ask_unless_auto_approve(&mut app);

        let text = card_text(&mut app);
        assert!(text.contains("Ask unless auto-approve"), "{text}");
    })
}

/// The text of each profile card the page shows when the settings hold a second, untitled profile.
fn cards_with_a_second_profile(app: &mut App) -> Vec<String> {
    initialize_app(app);
    let second = AIExecutionProfilesModel::handle(app)
        .update(app, |profiles, ctx| profiles.create_profile(ctx))
        .expect("a second profile is created");
    assert!(
        app.read(|ctx| AIExecutionProfilesModel::as_ref(ctx).get_all_profile_ids())
            .contains(&second),
        "the settings hold the second profile"
    );
    let page = add_page(app);
    let cards = page.read(app, |page, _| page.profile_views.clone());
    cards
        .iter()
        .map(|card| {
            card.read(app, |card, ctx| card.render(ctx).debug_text_content())
                .unwrap_or_default()
        })
        .collect()
}

#[test]
fn offline_the_page_lists_only_the_default_profile() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let cards = cards_with_a_second_profile(&mut app);

        assert_eq!(cards.len(), 1, "{cards:?}");
        assert!(cards[0].contains("Default"), "{cards:?}");
    })
}

#[test]
fn online_the_page_lists_every_profile() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let cards = cards_with_a_second_profile(&mut app);

        assert_eq!(cards.len(), 2, "{cards:?}");
        assert!(
            cards.iter().any(|card| card.contains("Untitled")),
            "{cards:?}"
        );
    })
}
