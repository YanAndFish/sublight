//! Asking the agent about a block from the terminal: where the next prompt goes.

use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::agent::{AIAgentContext, AIAgentInput};
use crate::ai::blocklist::{
    BlocklistAIHistoryModel, InputConfig, InputType, InputTypeAutoDetectionSource,
};
use crate::ai_assistant::AskAIType;
use crate::editor::EditorAction;
use crate::settings::{InputBoxType, InputSettings};
use crate::terminal::TerminalView;
use crate::terminal::model::terminal_model::BlockIndex;
use crate::terminal::session_settings::SessionSettings;
use crate::terminal::view::AskAISource;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

const SHELL_LOCKED: InputConfig = InputConfig {
    input_type: InputType::Shell,
    is_locked: true,
};

const SHELL_UNLOCKED: InputConfig = InputConfig {
    input_type: InputType::Shell,
    is_locked: false,
};

const AGENT_UNLOCKED: InputConfig = InputConfig {
    input_type: InputType::AI,
    is_locked: false,
};

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn set_autodetection(app: &mut App, enabled: bool) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .nld_in_terminal_enabled_internal
            .set_value(enabled, ctx)
            .expect("the setting is written");
    });
}

fn set_input_box(app: &mut App, input_box: InputBoxType) {
    SessionSettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .honor_ps1
            .set_value(input_box == InputBoxType::Classic, ctx)
            .expect("the setting is written");
    });
    InputSettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .input_box_type
            .set_value(input_box, ctx)
            .expect("the setting is written");
        assert_eq!(settings.input_type(ctx), input_box);
    });
}

/// A pane whose next prompt `engine` answers, after the command `false` ran in it.
fn pane_with_a_block(app: &mut App, engine: AgentEngine) -> (ViewHandle<TerminalView>, BlockIndex) {
    initialize_app_for_terminal_view(app);
    set_engine(app, engine);
    let pane = add_window_with_terminal(app, None);
    let block = pane.update(app, |view, _| {
        let mut model = view.model.lock();
        model.simulate_block("false", "oops\r\n");
        model
            .block_list()
            .last_non_hidden_block_by_index()
            .expect("the block is shown")
    });
    (pane, block)
}

fn input_config(app: &App, pane: &ViewHandle<TerminalView>) -> InputConfig {
    pane.read(app, |view, ctx| {
        view.ai_input_model().as_ref(ctx).input_config()
    })
}

fn act(app: &mut App, pane: &ViewHandle<TerminalView>, action: TerminalAction) {
    pane.update(app, |view, ctx| view.handle_action(&action, ctx));
}

/// Clicks the attach button on the block.
fn attach_with_the_block_button(app: &mut App, pane: &ViewHandle<TerminalView>, block: BlockIndex) {
    act(
        app,
        pane,
        TerminalAction::AskAIAssistant { block_index: block },
    );
}

/// Picks "Attach as agent context" in the menu of the selected blocks.
fn attach_the_selection_from_the_menu(app: &mut App, pane: &ViewHandle<TerminalView>) {
    act(
        app,
        pane,
        TerminalAction::ContextMenu(ContextMenuAction::AskAI(AskAISource::SelectedBlocks)),
    );
}

/// The commands of the blocks the next prompt takes as context.
fn pending_blocks(app: &App, pane: &ViewHandle<TerminalView>) -> Vec<String> {
    pane.read(app, |view, ctx| {
        let model = view.model.lock();
        view.ai_context_model()
            .as_ref(ctx)
            .pending_context_block_ids()
            .iter()
            .filter_map(|id| model.block_list().block_with_id(id))
            .map(|block| block.command_to_string())
            .collect()
    })
}

fn type_text(app: &mut App, pane: &ViewHandle<TerminalView>, text: &str) {
    let input = pane.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| input.replace_buffer_content(text, ctx));
}

fn press(app: &mut App, pane: &ViewHandle<TerminalView>, key: EditorAction) {
    let editor = pane.read(app, |view, ctx| view.input().as_ref(ctx).editor().clone());
    editor.update(app, |editor, ctx| editor.handle_action(&key, ctx));
}

/// Types `prompt` into the input and presses Enter.
fn submit(app: &mut App, pane: &ViewHandle<TerminalView>, prompt: &str) {
    type_text(app, pane, prompt);
    let input = pane.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| input.input_enter(ctx));
}

/// The prompt the agent view of the pane sent, and the commands of the blocks sent with it.
fn sent_prompt(app: &App, pane: &ViewHandle<TerminalView>) -> Option<(String, Vec<String>)> {
    pane.read(app, |view, ctx| {
        let id = view
            .agent_view_controller()
            .as_ref(ctx)
            .agent_view_state()
            .active_conversation_id()?;
        let conversation = BlocklistAIHistoryModel::as_ref(ctx).conversation(&id)?;
        conversation
            .all_exchanges()
            .into_iter()
            .flat_map(|exchange| exchange.input.iter())
            .find_map(|input| match input {
                AIAgentInput::UserQuery { query, context, .. } => Some((
                    query.clone(),
                    context
                        .iter()
                        .filter_map(|context| match context {
                            AIAgentContext::Block(block) => Some(block.command.clone()),
                            _ => None,
                        })
                        .collect(),
                )),
                _ => None,
            })
    })
}

#[test]
fn offline_attaching_a_block_sends_the_next_prompt_to_the_harness_with_the_block() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);

        attach_with_the_block_button(&mut app, &pane, block);
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);
        assert_eq!(pending_blocks(&app, &pane), ["false"]);

        submit(&mut app, &pane, "why did this fail");

        assert_eq!(
            sent_prompt(&app, &pane),
            Some(("why did this fail".to_owned(), vec!["false".to_owned()]))
        );
        let buffer = pane.read(&app, |view, ctx| view.input().as_ref(ctx).buffer_text(ctx));
        assert!(buffer.is_empty(), "{buffer}");
    })
}

#[test]
fn offline_selecting_a_block_keeps_the_shell_and_attaching_it_from_the_menu_switches() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, _) = pane_with_a_block(&mut app, AgentEngine::DirectModel);

        act(&mut app, &pane, TerminalAction::SelectPriorBlock);
        assert_eq!(pending_blocks(&app, &pane), ["false"]);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);

        attach_the_selection_from_the_menu(&mut app, &pane);
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);
        assert_eq!(pending_blocks(&app, &pane), ["false"]);
    })
}

#[test]
fn offline_esc_after_attaching_a_block_returns_the_input_to_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

        let editor = pane.read(&app, |view, ctx| view.input().as_ref(ctx).editor().clone());
        editor.update(&mut app, |editor, ctx| editor.escape(ctx));

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_with_autodetection_on_attaching_a_block_switches_the_input_as_before() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        set_autodetection(&mut app, true);
        assert_eq!(input_config(&app, &pane), SHELL_UNLOCKED);

        attach_with_the_block_button(&mut app, &pane, block);

        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);
    })
}

#[test]
fn offline_attaching_a_block_in_an_external_agent_pane_keeps_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::ExternalAgent);

        attach_with_the_block_button(&mut app, &pane, block);

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn online_attaching_a_block_keeps_a_locked_shell_input() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);

        attach_with_the_block_button(&mut app, &pane, block);

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_attaching_a_block_in_an_external_agent_pane_with_autodetection_on_attaches_nothing() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::ExternalAgent);
        set_autodetection(&mut app, true);

        attach_with_the_block_button(&mut app, &pane, block);

        assert_eq!(input_config(&app, &pane), SHELL_UNLOCKED);
        assert!(pending_blocks(&app, &pane).is_empty());
    })
}

#[test]
fn offline_deselecting_the_attached_block_returns_the_input_to_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);

        act(&mut app, &pane, TerminalAction::SelectNextBlock);
        assert!(pending_blocks(&app, &pane).is_empty());
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);

        submit(&mut app, &pane, "ls");
        assert_eq!(sent_prompt(&app, &pane), None);
    })
}

#[test]
fn offline_a_prompt_typed_before_deselecting_the_block_still_goes_to_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);
        type_text(&mut app, &pane, "why did this fail");

        act(&mut app, &pane, TerminalAction::SelectNextBlock);
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

        press(&mut app, &pane, EditorAction::DeleteAllLeft);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_ctrl_c_after_attaching_returns_the_input_to_the_shell() {
    for (input_box, draft) in [
        (InputBoxType::Universal, ""),
        (InputBoxType::Universal, "why"),
        (InputBoxType::Classic, "why"),
    ] {
        App::test((), |mut app| async move {
            let _offline = override_offline(true);
            let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
            let _agent_view = FeatureFlag::AgentView.override_enabled(true);
            let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
            set_input_box(&mut app, input_box);
            attach_with_the_block_button(&mut app, &pane, block);
            type_text(&mut app, &pane, draft);
            assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

            press(&mut app, &pane, EditorAction::CtrlC);
            assert_eq!(
                input_config(&app, &pane),
                SHELL_LOCKED,
                "{input_box:?}, {draft:?}"
            );

            submit(&mut app, &pane, "ls");
            assert_eq!(sent_prompt(&app, &pane), None);
        })
    }
}

#[test]
fn offline_deleting_the_draft_keeps_asking_about_the_attached_block() {
    for input_box in [InputBoxType::Universal, InputBoxType::Classic] {
        App::test((), |mut app| async move {
            let _offline = override_offline(true);
            let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
            let _agent_view = FeatureFlag::AgentView.override_enabled(true);
            let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
            set_input_box(&mut app, input_box);
            attach_with_the_block_button(&mut app, &pane, block);
            type_text(&mut app, &pane, "why");

            press(&mut app, &pane, EditorAction::DeleteAllLeft);
            assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED, "{input_box:?}");
            press(&mut app, &pane, EditorAction::Backspace);
            assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED, "{input_box:?}");

            submit(&mut app, &pane, "what does this mean");
            assert_eq!(
                sent_prompt(&app, &pane),
                Some(("what does this mean".to_owned(), vec!["false".to_owned()]))
            );
        })
    }
}

#[test]
fn offline_toggling_autodetection_keeps_asking_about_the_attached_block() {
    for (initially, toggles) in [(true, vec![false]), (false, vec![true, false])] {
        App::test((), |mut app| async move {
            let _offline = override_offline(true);
            let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
            let _agent_view = FeatureFlag::AgentView.override_enabled(true);
            let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
            set_autodetection(&mut app, initially);
            attach_with_the_block_button(&mut app, &pane, block);

            for enabled in toggles {
                set_autodetection(&mut app, enabled);
                assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED, "{enabled}");
            }

            submit(&mut app, &pane, "why did this fail");
            assert_eq!(
                sent_prompt(&app, &pane),
                Some(("why did this fail".to_owned(), vec!["false".to_owned()]))
            );
        })
    }
}

#[test]
fn offline_turning_autodetection_off_with_nothing_attached_locks_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        set_autodetection(&mut app, true);
        attach_with_the_block_button(&mut app, &pane, block);
        act(&mut app, &pane, TerminalAction::SelectNextBlock);
        assert!(pending_blocks(&app, &pane).is_empty());

        set_autodetection(&mut app, false);

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_switching_to_the_external_agent_returns_an_empty_input_to_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);

        set_engine(&mut app, AgentEngine::ExternalAgent);

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_a_prompt_typed_before_switching_to_the_external_agent_does_not_become_a_command() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);
        type_text(&mut app, &pane, "why did this fail");

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

        press(&mut app, &pane, EditorAction::DeleteAllLeft);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_turning_ai_off_after_attaching_returns_the_input_to_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        attach_with_the_block_button(&mut app, &pane, block);
        type_text(&mut app, &pane, "why did this fail");

        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .is_any_ai_enabled
                .set_value(false, ctx)
                .expect("the setting is written");
        });

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

/// The input state is saved with the pane, but what was attached is not.
#[test]
fn offline_a_pane_saved_while_asking_is_restored_to_the_shell() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        let tips = app.add_model(|_| Default::default());

        let (_, pane) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
            TerminalView::new_for_test_with_input_config(
                tips,
                None,
                false,
                Some(AGENT_UNLOCKED),
                ctx,
            )
        });

        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn offline_attached_text_keeps_the_input_asking_until_it_is_detached() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, _) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        let set_attached_text = |app: &mut App, text: Option<&str>| {
            let context = pane.read(app, |view, _| view.ai_context_model().clone());
            context.update(app, |context, ctx| {
                context.set_pending_context_selected_text(text.map(str::to_owned), false, ctx);
            });
        };
        set_attached_text(&mut app, Some("oops"));
        pane.update(&mut app, |view, ctx| {
            let ask = AskAIType::FromTextSelection {
                text: "oops".to_owned().into(),
                populate_input_box: false,
            };
            view.ask_blocklist_ai(&ask, ctx);
        });
        assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

        set_attached_text(&mut app, None);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
    })
}

#[test]
fn esc_after_attaching_leaves_the_block_selected_offline_as_online() {
    for offline in [true, false] {
        App::test((), |mut app| async move {
            let _offline = override_offline(offline);
            let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
            let _agent_view = FeatureFlag::AgentView.override_enabled(true);
            let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
            set_autodetection(&mut app, true);
            attach_with_the_block_button(&mut app, &pane, block);
            assert_eq!(input_config(&app, &pane), AGENT_UNLOCKED);

            press(&mut app, &pane, EditorAction::Escape);

            assert_eq!(input_config(&app, &pane), SHELL_LOCKED);
            assert_eq!(pending_blocks(&app, &pane), ["false"], "offline: {offline}");
        })
    }
}

#[test]
fn offline_attaching_a_block_to_a_locked_input_is_recorded_as_asking() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let (pane, block) = pane_with_a_block(&mut app, AgentEngine::DirectModel);
        assert_eq!(input_config(&app, &pane), SHELL_LOCKED);

        attach_with_the_block_button(&mut app, &pane, block);

        let source = pane.read(&app, |view, ctx| {
            view.ai_input_model()
                .as_ref(ctx)
                .last_ai_autodetection_source()
        });
        assert_eq!(source, Some(InputTypeAutoDetectionSource::AskAi));
    })
}
