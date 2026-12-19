//! Asking the agent about a block from the terminal: where the next prompt goes.

use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::{App, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::agent::{AIAgentContext, AIAgentInput};
use crate::ai::blocklist::{BlocklistAIHistoryModel, InputConfig, InputType};
use crate::terminal::TerminalView;
use crate::terminal::model::terminal_model::BlockIndex;
use crate::terminal::view::AskAISource;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

const SHELL_LOCKED: InputConfig = InputConfig {
    input_type: InputType::Shell,
    is_locked: true,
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

/// Types `prompt` into the input and presses Enter.
fn submit(app: &mut App, pane: &ViewHandle<TerminalView>, prompt: &str) {
    let input = pane.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| {
        input.replace_buffer_content(prompt, ctx);
        input.input_enter(ctx);
    });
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
        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .nld_in_terminal_enabled_internal
                .set_value(true, ctx)
                .expect("the setting is written");
        });
        assert_eq!(
            input_config(&app, &pane),
            InputConfig {
                input_type: InputType::Shell,
                is_locked: false,
            }
        );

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
