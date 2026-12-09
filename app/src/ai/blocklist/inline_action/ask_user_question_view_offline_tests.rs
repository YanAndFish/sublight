//! The choices the question card's first-use bar offers offline, where a conversation's
//! auto-approve is never on.

use ai::agent::action::{AskUserQuestionItem, AskUserQuestionOption, AskUserQuestionType};
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, ViewHandle};

use super::{AskUserQuestionView, AskUserQuestionViewAction};
use crate::ai::agent::AIAgentActionId;
use crate::ai::blocklist::hooks::test_utils::{action_model, hook_test_app};
use crate::ai::execution_profiles::AskUserQuestionPermission;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;

fn question() -> AskUserQuestionItem {
    AskUserQuestionItem {
        question_id: "q1".to_owned(),
        question: "Question".to_owned(),
        question_type: AskUserQuestionType::MultipleChoice {
            is_multiselect: false,
            options: vec![AskUserQuestionOption {
                label: "Stable".to_owned(),
                recommended: false,
            }],
            supports_other: false,
        },
    }
}

/// A question card showing its first-use bar in a pane whose profile asks unless auto-approve is
/// on.
fn card_with_first_use_bar(app: &mut App) -> ViewHandle<AskUserQuestionView> {
    let harness = hook_test_app(app);
    let action_model = action_model(app, &harness);
    AIExecutionProfilesModel::handle(app).update(app, |profiles, ctx| {
        let profile_id = profiles.default_profile_id();
        profiles.set_ask_user_question(
            &profile_id,
            AskUserQuestionPermission::AskExceptInAutoApprove,
            ctx,
        );
    });
    let conversation_id = harness.conversation_id;
    let (_, card) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
        AskUserQuestionView::new(
            action_model,
            conversation_id,
            AIAgentActionId::from("ask".to_owned()),
            vec![question()],
            ctx,
        )
    });
    let terminal_view_id = harness.terminal_view_id;
    card.update(app, |card, ctx| {
        card.init_speedbump_dropdown(ctx);
        card.refresh_speedbump_dropdown_selection(terminal_view_id, ctx);
    });
    card
}

fn stored_ask_question(app: &App) -> AskUserQuestionPermission {
    app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .default_profile(ctx)
            .data()
            .ask_user_question
    })
}

fn shown_choice(
    app: &App,
    card: &ViewHandle<AskUserQuestionView>,
) -> Option<AskUserQuestionViewAction> {
    card.read(app, |card, ctx| {
        card.speedbump_dropdown
            .as_ref()
            .expect("the bar has its dropdown")
            .as_ref(ctx)
            .selected_action()
    })
}

/// Whether the first-use bar has a choice for `permission`. The dropdown tells only by selecting
/// it, so the selection is put back afterwards.
fn offers_choice(
    app: &mut App,
    card: &ViewHandle<AskUserQuestionView>,
    permission: AskUserQuestionPermission,
) -> bool {
    let choice = AskUserQuestionViewAction::SetPermission(permission);
    let dropdown = card
        .read(app, |card, _| card.speedbump_dropdown.clone())
        .expect("the bar has its dropdown");
    dropdown.update(app, |dropdown, ctx| {
        let shown = dropdown.selected_action();
        dropdown.set_selected_by_action(choice.clone(), ctx);
        let offered = dropdown.selected_action() == Some(choice);
        match shown {
            Some(shown) => dropdown.set_selected_by_action(shown, ctx),
            None => dropdown.set_selected_to_none(ctx),
        }
        offered
    })
}

#[test]
fn offline_the_first_use_bar_shows_asking_unless_auto_approve_as_always_asking() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove, Never};

    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let card = card_with_first_use_bar(&mut app);

        assert_eq!(
            shown_choice(&app, &card),
            Some(AskUserQuestionViewAction::SetPermission(AlwaysAsk))
        );
        assert_eq!(stored_ask_question(&app), AskExceptInAutoApprove);
        assert!(!offers_choice(&mut app, &card, AskExceptInAutoApprove));
        assert!(offers_choice(&mut app, &card, Never));
        assert!(offers_choice(&mut app, &card, AlwaysAsk));
    })
}

#[test]
fn online_the_first_use_bar_offers_and_shows_asking_unless_auto_approve() {
    use AskUserQuestionPermission::AskExceptInAutoApprove;

    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let card = card_with_first_use_bar(&mut app);

        assert_eq!(
            shown_choice(&app, &card),
            Some(AskUserQuestionViewAction::SetPermission(
                AskExceptInAutoApprove
            ))
        );
        assert!(offers_choice(&mut app, &card, AskExceptInAutoApprove));
    })
}
