//! The profiles page offline: what settings search finds on it, how it describes profiles, which
//! profiles it lists and what their cards show.

use cloud_object_models::AskUserQuestionPermission;
use warp_core::offline::override_offline;
use warp_features::FeatureFlag;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, View as _, ViewHandle};

use super::{AgentProfilesPageView, AgentsWidget};
use crate::Appearance;
use crate::ai::execution_profiles::ExecutionProfileId;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings_view::engine_label;
use crate::settings_view::execution_profile_view::ExecutionProfileView;
use crate::settings_view::settings_page::{SettingsPageMeta as _, SettingsWidget as _};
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
    "Interact with running commands:",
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
fn offline_the_summary_card_leaves_out_the_rows_the_editor_leaves_out() {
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
        assert!(text.contains("Ask questions: Always ask"), "{text}");
        assert!(!text.contains("Ask unless auto-approve"), "{text}");
    })
}

#[test]
fn online_the_summary_card_shows_asking_unless_auto_approve() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        ask_unless_auto_approve(&mut app);

        let text = card_text(&mut app);
        assert!(
            text.contains("Ask questions: Ask unless auto-approve"),
            "{text}"
        );
    })
}

/// The text of the profiles section, which holds the page's description.
fn profiles_section_text(app: &App, page: &ViewHandle<AgentProfilesPageView>) -> String {
    page.read(app, |page, ctx| {
        AgentsWidget::default()
            .render(page, Appearance::as_ref(ctx), ctx)
            .debug_text_content()
            .unwrap_or_default()
    })
}

const UPSTREAM_PROFILES_DESCRIPTION: &str = "scope them to individual projects";
const EXTERNAL_AGENT_KEEPS_ITS_OWN: &str = "keeps its own permissions and model";

#[test]
fn offline_the_profiles_section_names_the_engine_the_profile_applies_to() {
    App::test((), |mut app| async move {
        let _revamp = FeatureFlag::ProfilesDesignRevamp.override_enabled(true);
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        let text = profiles_section_text(&app, &page);
        for fact in [
            engine_label(AgentEngine::DirectModel),
            engine_label(AgentEngine::ExternalAgent),
            EXTERNAL_AGENT_KEEPS_ITS_OWN,
        ] {
            assert!(text.contains(fact), "{fact:?} is missing:\n{text}");
        }
        assert!(!text.contains(UPSTREAM_PROFILES_DESCRIPTION), "{text}");
    })
}

#[test]
fn online_the_profiles_section_keeps_its_description() {
    App::test((), |mut app| async move {
        let _revamp = FeatureFlag::ProfilesDesignRevamp.override_enabled(true);
        let _online = override_offline(false);
        initialize_app(&mut app);
        let page = add_page(&mut app);

        let text = profiles_section_text(&app, &page);
        assert!(text.contains(UPSTREAM_PROFILES_DESCRIPTION), "{text}");
        assert!(!text.contains(EXTERNAL_AGENT_KEEPS_ITS_OWN), "{text}");
    })
}

/// Creates an untitled profile.
fn create_profile(app: &mut App) -> ExecutionProfileId {
    AIExecutionProfilesModel::handle(app)
        .update(app, |profiles, ctx| profiles.create_profile(ctx))
        .expect("a profile is created")
}

fn delete_profile(app: &mut App, profile_id: &ExecutionProfileId) {
    AIExecutionProfilesModel::handle(app).update(app, |profiles, ctx| {
        profiles.delete_profile(profile_id, ctx);
    });
}

/// Opens the page while the settings hold a second profile, and returns the page and that profile.
fn page_with_a_second_profile(
    app: &mut App,
) -> (ViewHandle<AgentProfilesPageView>, ExecutionProfileId) {
    initialize_app(app);
    let second = create_profile(app);
    (add_page(app), second)
}

/// The text of each profile card in the page's window.
fn cards(app: &App, page: &ViewHandle<AgentProfilesPageView>) -> Vec<String> {
    let window_id = app.read(|ctx| page.window_id(ctx));
    app.views_of_type::<ExecutionProfileView>(window_id)
        .unwrap_or_default()
        .iter()
        .map(|card| {
            card.read(app, |card, ctx| card.render(ctx).debug_text_content())
                .unwrap_or_default()
        })
        .collect()
}

fn assert_lists_only_the_default_profile(app: &App, page: &ViewHandle<AgentProfilesPageView>) {
    let cards = cards(app, page);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].contains("Default"), "{cards:?}");
}

#[test]
fn offline_the_page_lists_only_the_default_profile() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let (page, _) = page_with_a_second_profile(&mut app);

        assert_lists_only_the_default_profile(&app, &page);
    })
}

#[test]
fn online_the_page_lists_every_profile() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let (page, _) = page_with_a_second_profile(&mut app);

        let cards = cards(&app, &page);
        assert_eq!(cards.len(), 2, "{cards:?}");
        assert!(
            cards.iter().any(|card| card.contains("Untitled")),
            "{cards:?}"
        );
    })
}

#[test]
fn offline_the_page_still_lists_only_the_default_profile_after_profiles_change() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let (page, second) = page_with_a_second_profile(&mut app);

        create_profile(&mut app);
        assert_lists_only_the_default_profile(&app, &page);
        delete_profile(&mut app, &second);
        assert_lists_only_the_default_profile(&app, &page);
    })
}

#[test]
fn online_the_page_follows_profiles_created_and_deleted_while_it_is_open() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let (page, second) = page_with_a_second_profile(&mut app);

        create_profile(&mut app);
        assert_eq!(cards(&app, &page).len(), 3);
        delete_profile(&mut app, &second);
        assert_eq!(cards(&app, &page).len(), 2);
    })
}
