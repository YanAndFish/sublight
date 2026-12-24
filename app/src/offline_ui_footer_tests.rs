//! The "Use Agent" footer offline: where the harness answers, it gives back a command the harness
//! monitored and the user took over, and offers the agent for a command the user started.

use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::{App, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::offers_use_agent_footer;
use crate::ai::agent::AIAgentActionId;
use crate::ai::agent::conversation::{AIConversation, ConversationDriver};
use crate::ai::agent::task::TaskId;
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::blocklist::block::cli_controller::UserTakeOverReason;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::AISettings;
use crate::terminal::TerminalView;
use crate::terminal::model::ansi::{
    BootstrappedValue, CommandFinishedValue, CompletionMetadata, Handler as _, InitShellValue,
    PrecmdValue, PromptMetadata,
};
use crate::terminal::view::TerminalAction;
use crate::terminal::view::use_agent_footer::UseAgentToolbar;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

/// A token the harness gives the conversations it answers.
const HARNESS_TOKEN: &str = "native-harness:4a3c2e0d-1b9f-4c8e-8f6a-0d2c1b3a4e5f";

/// The engine that answered the conversation whose command a pane runs.
#[derive(Debug, Clone, Copy)]
enum AnsweredBy {
    Harness,
    ExternalAgent,
}

/// A pane whose shell has bootstrapped and shown its first prompt, as every pane in the app has
/// before its first command.
fn bootstrapped_pane(app: &mut App) -> ViewHandle<TerminalView> {
    let pane = add_window_with_terminal(app, None);
    pane.update(app, |view, _| {
        let mut model = view.model.lock();
        model.init_shell(InitShellValue {
            session_id: 0.into(),
            shell: "zsh".to_owned(),
            ..Default::default()
        });
        model.bootstrapped(BootstrappedValue {
            shell: "zsh".to_owned(),
            ..Default::default()
        });
        let session_id = model
            .block_list()
            .active_block()
            .session_id()
            .map(|id| id.as_u64());
        model.command_finished(CommandFinishedValue {
            completion_metadata: CompletionMetadata::default(),
            session_id,
        });
        model.precmd_with_completion_metadata(PrecmdValue {
            completion_metadata: CompletionMetadata::default(),
            prompt_metadata: PromptMetadata {
                session_id,
                ..Default::default()
            },
        });
    });
    pane
}

/// A pane running a command that a conversation the `engine` answered requested and monitored, and
/// that the user then took over.
fn pane_with_a_taken_over_command(app: &mut App, engine: AnsweredBy) -> ViewHandle<TerminalView> {
    let pane = bootstrapped_pane(app);
    let conversation = match engine {
        AnsweredBy::Harness => {
            let mut conversation = AIConversation::with_driver(ConversationDriver::Native);
            conversation.set_server_conversation_token(HARNESS_TOKEN.to_owned());
            conversation
        }
        AnsweredBy::ExternalAgent => {
            AIConversation::with_driver(ConversationDriver::ExternalHarness)
        }
    };
    let conversation_id = conversation.id();
    let surface = pane.id();
    BlocklistAIHistoryModel::handle(&*app).update(app, |history, ctx| {
        history.restore_conversations(surface, vec![conversation], ctx);
    });
    pane.update(app, |view, _| {
        let mut model = view.model.lock();
        model.simulate_long_running_block("npm run dev", "listening on 3000");
        let block = model.block_list_mut().active_block_mut();
        let subtask = TaskId::new("cli-1".to_owned());
        block.set_agent_interaction_mode_for_requested_command(
            AIAgentActionId::from("call-1".to_owned()),
            Some(subtask.clone()),
            conversation_id,
        );
        block
            .set_agent_interaction_mode_for_agent_monitored_command(&subtask, conversation_id)
            .expect("the agent monitors its command");
        block
            .take_over_control_for_user(UserTakeOverReason::Manual)
            .expect("the user takes the command over");
    });
    pane
}

/// A pane running a command the user started, for which upstream offers to bring in the agent.
fn pane_running_a_command_of_the_user(app: &mut App) -> ViewHandle<TerminalView> {
    let pane = bootstrapped_pane(app);
    pane.update(app, |view, _| {
        let mut model = view.model.lock();
        model.simulate_long_running_block("ssh localhost", "Password:");
        assert!(
            model
                .block_list()
                .active_block()
                .is_eligible_to_tag_in_agent()
        );
    });
    pane
}

/// Whether the footer may show below the command `pane` runs.
fn offers_footer(app: &App, pane: &ViewHandle<TerminalView>) -> bool {
    pane.read(app, |view, ctx| {
        offers_use_agent_footer(
            view.model.lock().block_list().active_block(),
            pane.id(),
            ctx,
        )
    })
}

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

#[test]
fn offline_the_footer_gives_back_a_command_the_harness_monitored_but_not_the_external_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let harness = pane_with_a_taken_over_command(&mut app, AnsweredBy::Harness);
        let external = pane_with_a_taken_over_command(&mut app, AnsweredBy::ExternalAgent);

        assert!(offers_footer(&app, &harness));
        assert!(!offers_footer(&app, &external));
    })
}

/// A pane with no conversation is judged by the engine setting, which answers its next prompt.
#[test]
fn offline_the_footer_offers_the_agent_for_a_command_the_user_started_only_where_the_harness_answers()
 {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = pane_running_a_command_of_the_user(&mut app);

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(offers_footer(&app, &pane));
        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(!offers_footer(&app, &pane));
    })
}

#[test]
fn online_the_footer_is_left_to_upstream_whatever_answers() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app_for_terminal_view(&mut app);
        let panes = [
            pane_with_a_taken_over_command(&mut app, AnsweredBy::Harness),
            pane_with_a_taken_over_command(&mut app, AnsweredBy::ExternalAgent),
            pane_running_a_command_of_the_user(&mut app),
        ];

        for pane in &panes {
            assert!(offers_footer(&app, pane));
        }
    })
}

/// Presses the shortcut that stands for the footer's button, the block's hover button and the
/// Command Palette entry.
fn press_use_agent(app: &mut App, pane: &ViewHandle<TerminalView>) {
    pane.update(app, |view, ctx| {
        view.handle_action(&TerminalAction::SetInputModeAgent, ctx)
    });
}

/// Whether the pane's agent was brought into the command the user started: the command's block says
/// so, and the agent view is open for the question.
fn agent_brought_in(app: &App, pane: &ViewHandle<TerminalView>) -> (bool, bool) {
    pane.read(app, |view, ctx| {
        let model = view.model.lock();
        (
            model.block_list().active_block().is_agent_tagged_in(),
            view.agent_view_controller().as_ref(ctx).is_active(),
        )
    })
}

#[test]
fn offline_the_shortcut_brings_the_agent_into_a_command_of_the_user_only_where_the_harness_answers()
{
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = pane_running_a_command_of_the_user(&mut app);

        set_engine(&mut app, AgentEngine::ExternalAgent);
        press_use_agent(&mut app, &pane);
        assert_eq!(agent_brought_in(&app, &pane), (false, false));

        set_engine(&mut app, AgentEngine::DirectModel);
        press_use_agent(&mut app, &pane);
        assert_eq!(agent_brought_in(&app, &pane), (true, true));
    })
}

#[test]
fn offline_the_shortcut_gives_no_command_back_to_the_external_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = pane_with_a_taken_over_command(&mut app, AnsweredBy::ExternalAgent);

        press_use_agent(&mut app, &pane);

        pane.read(&app, |view, _| {
            let model = view.model.lock();
            assert!(!model.block_list().active_block().is_agent_in_control());
        });
    })
}

/// Whether the footer is in the block list of `pane`, the only pane of its window.
fn shows_footer(app: &App, pane: &ViewHandle<TerminalView>) -> bool {
    let window_id = app.read(|ctx| pane.window_id(ctx));
    let footers = app
        .views_of_type::<UseAgentToolbar>(window_id)
        .unwrap_or_default();
    pane.read(app, |view, _| {
        let model = view.model.lock();
        footers.iter().any(|footer| {
            model
                .block_list()
                .rich_content_row_range(footer.id())
                .is_some()
        })
    })
}

#[test]
fn offline_the_footer_follows_the_engine_setting_while_a_command_of_the_user_runs() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let pane = pane_running_a_command_of_the_user(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(!shows_footer(&app, &pane));

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(shows_footer(&app, &pane));

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(!shows_footer(&app, &pane));
    })
}
