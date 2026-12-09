//! The hint to attach a failed command's output, by the agent that answers the next prompt.

use settings::Setting as _;
use warp_core::command::ExitCode;
use warp_core::offline::override_offline;
use warpui::{App, SingletonEntity as _, View as _, ViewHandle};

use crate::ai::native_harness::engine::AgentEngine;
use crate::offline_ui::test_util::move_to_an_undrawn_window;
use crate::settings::AISettings;
use crate::terminal::TerminalView;
use crate::terminal::model::ansi::{
    CommandFinishedValue, CompletionMetadata, Handler as _, PrecmdValue, PromptMetadata,
};
use crate::terminal::model::block::BlockId;
use crate::terminal::view::init::{
    SELECT_PREVIOUS_BLOCK_ACTION_NAME, init as init_terminal_bindings,
};
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};
use crate::util::bindings::keybinding_name_to_keystroke;

const HINT: &str = "attach `false` output as agent context";

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

/// A pane whose last command, `false`, failed.
fn pane_after_a_failed_command(app: &mut App) -> ViewHandle<TerminalView> {
    initialize_app_for_terminal_view(app);
    app.update(init_terminal_bindings);
    let pane = add_window_with_terminal(app, None);
    pane.update(app, |view, _| {
        let mut model = view.model.lock();
        model.simulate_long_running_block("false", "oops\r\n");
        let completion_metadata = CompletionMetadata {
            exit_code: ExitCode::from(1),
            next_block_id: BlockId::new(),
        };
        model.command_finished(CommandFinishedValue {
            completion_metadata: completion_metadata.clone(),
            session_id: None,
        });
        model.precmd_with_completion_metadata(PrecmdValue {
            completion_metadata,
            prompt_metadata: PromptMetadata {
                session_id: Some(0),
                ..Default::default()
            },
        });
    });
    pane.read(app, |view, ctx| {
        let model = view.model.lock();
        let block = model.block_list().last_non_hidden_block();
        assert_eq!(
            block.map(|block| (
                block.command_to_string(),
                block.exit_code().was_successful()
            )),
            Some(("false".to_owned(), false)),
            "the last block shown is the failed command"
        );
        assert!(
            keybinding_name_to_keystroke(SELECT_PREVIOUS_BLOCK_ACTION_NAME, ctx).is_some(),
            "the hint names the select-previous-block binding"
        );
    });
    pane
}

fn message_bar_text(app: &App, pane: &ViewHandle<TerminalView>) -> String {
    pane.read(app, |view, ctx| {
        view.input()
            .as_ref(ctx)
            .terminal_input_message_bar
            .as_ref(ctx)
            .render(ctx)
            .debug_text_content()
            .unwrap_or_default()
    })
}

#[test]
fn offline_the_failed_command_hint_shows_when_the_harness_answers_the_next_prompt() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_after_a_failed_command(&mut app);

        set_engine(&mut app, AgentEngine::DirectModel);
        let text = message_bar_text(&app, &pane);
        assert!(text.contains(HINT), "{text}");

        set_engine(&mut app, AgentEngine::ExternalAgent);
        let text = message_bar_text(&app, &pane);
        assert!(!text.contains(HINT), "{text}");
    })
}

#[test]
fn the_message_bar_redraws_when_the_engine_setting_changes() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = add_window_with_terminal(&mut app, None);
        let (bar, pane_window) = pane.read(&app, |view, ctx| {
            let bar = view.input().as_ref(ctx).terminal_input_message_bar.id();
            (bar, pane.window_id(ctx))
        });
        let window = move_to_an_undrawn_window(&mut app, bar, pane_window);
        assert!(!app.has_window_invalidations(window));

        set_engine(&mut app, AgentEngine::ExternalAgent);

        assert!(app.has_window_invalidations(window));
    })
}

#[test]
fn online_the_failed_command_hint_shows_whatever_the_engine() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let pane = pane_after_a_failed_command(&mut app);

        for engine in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, engine);
            let text = message_bar_text(&app, &pane);
            assert!(text.contains(HINT), "{engine:?}: {text}");
        }
    })
}
