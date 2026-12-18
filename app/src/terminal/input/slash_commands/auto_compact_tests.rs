//! The compaction commands as a pane's input offers them, and `/auto-compact` as it runs it.

use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::{App, SingletonEntity as _, ViewHandle};

use crate::ai::agent::conversation::{AIConversation, ConversationDriver};
use crate::ai::native_harness::context_window::auto_compact_tokens;
use crate::ai::native_harness::engine::AgentEngine;
use crate::offline_ui::test_util::{open_in_agent_view, record_toasts};
use crate::search::slash_command_menu::StaticCommand;
use crate::search::slash_command_menu::static_commands::commands::{
    AUTO_COMPACT, COMPACT, COMPACT_AND,
};
use crate::settings::AISettings;
use crate::terminal::TerminalView;
use crate::terminal::input::slash_commands::SlashCommandDataSource as _;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

const UNSET: &str = "Conversations are compacted when a model call's input reaches 90% of the model's context \
     window.";

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

/// A pane whose agent view shows a conversation `driver` answers, or no engine has answered yet.
fn pane_showing(app: &mut App, driver: ConversationDriver) -> ViewHandle<TerminalView> {
    let pane = add_window_with_terminal(app, None);
    open_in_agent_view(app, &pane, AIConversation::with_driver(driver));
    pane
}

/// Whether the pane's slash command menu lists `command` and its input takes `typed` as the
/// command.
fn offers(
    app: &App,
    pane: &ViewHandle<TerminalView>,
    command: &StaticCommand,
    typed: &str,
) -> bool {
    let input = pane.read(app, |view, _| view.input().clone());
    let data_source = input.read(app, |input, _| input.slash_command_data_source.clone());
    data_source.read(app, |data_source, ctx| {
        let listed = data_source
            .parse_slash_command(typed)
            .is_some_and(|detected| detected.command.name == command.name);
        let runs = data_source.command_is_active(command, ctx);
        assert_eq!(listed, runs, "the menu and the input agree on {typed:?}");
        runs
    })
}

fn offers_command(app: &App, pane: &ViewHandle<TerminalView>) -> bool {
    offers(app, pane, &AUTO_COMPACT, "/auto-compact 400k")
}

#[test]
fn offline_the_command_is_offered_only_in_a_pane_the_harness_answers() {
    App::test((), |mut app| async move {
        let offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let unanswered = pane_showing(&mut app, ConversationDriver::Native);
        let external = pane_showing(&mut app, ConversationDriver::ExternalHarness);

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(offers_command(&app, &unanswered));
        assert!(
            !offers_command(&app, &external),
            "the external agent keeps answering its conversation"
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert!(!offers_command(&app, &unanswered));

        drop(offline);
        let _online = override_offline(false);
        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(!offers_command(&app, &unanswered));
    });
}

/// `/compact` and `/compact-and` are offered together where the harness answers; where the
/// external agent does, `/compact` stays for the agent's own command of that name.
#[test]
fn offline_compact_and_is_offered_with_compact_only_in_a_pane_the_harness_answers() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _summarize = FeatureFlag::SummarizationConversationCommand.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        let unanswered = pane_showing(&mut app, ConversationDriver::Native);
        let external = pane_showing(&mut app, ConversationDriver::ExternalHarness);
        set_engine(&mut app, AgentEngine::DirectModel);

        for (pane, by_the_harness) in [(&unanswered, true), (&external, false)] {
            assert!(offers(&app, pane, &COMPACT, "/compact keep it short"));
            assert_eq!(
                offers(&app, pane, &COMPACT_AND, "/compact-and now fix it"),
                by_the_harness
            );
        }
    });
}

#[test]
fn each_form_of_the_command_sets_clears_or_keeps_the_count_and_says_what_happens() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let toasts = record_toasts(&mut app);
        let pane = pane_showing(&mut app, ConversationDriver::Native);
        let input = pane.read(&app, |view, _| view.input().clone());
        // Submits `text` from the pane's input; returns the count set afterwards, the one toast
        // shown and what is left in the input.
        let submit = |app: &mut App, text: &str| {
            toasts.borrow_mut().clear();
            input.update(app, |input, ctx| {
                input
                    .editor()
                    .update(ctx, |editor, ctx| editor.set_buffer_text(text, ctx));
            });
            input.update(app, |input, ctx| input.input_enter(ctx));
            let [toast]: [String; 1] = toasts.borrow().clone().try_into().unwrap_or_else(|shown| {
                panic!("expected one toast for {text:?}, got {shown:?}");
            });
            let left = input.read(app, |input, ctx| input.buffer_text(ctx));
            (app.read(auto_compact_tokens), toast, left)
        };

        assert_eq!(
            submit(&mut app, "/auto-compact"),
            (None, UNSET.to_owned(), String::new())
        );
        assert_eq!(
            submit(&mut app, "/auto-compact 400k"),
            (
                Some(400_000),
                "Conversations are compacted when a model call's input reaches 400,000 tokens \
                 or 90% of the model's context window, whichever is lower."
                    .to_owned(),
                String::new()
            )
        );
        assert_eq!(
            submit(&mut app, "/auto-compact "),
            (
                Some(400_000),
                "Conversations are compacted when a model call's input reaches 400,000 tokens \
                 or 90% of the model's context window, whichever is lower."
                    .to_owned(),
                String::new()
            ),
            "no argument keeps the count"
        );
        assert_eq!(
            submit(&mut app, "/auto-compact 40ok"),
            (
                Some(400_000),
                "\"40ok\" is not a token count. Use a number such as 500000, 400k or 1.5m, or \
                 default."
                    .to_owned(),
                "/auto-compact 40ok".to_owned()
            ),
            "a typo is left in the input to fix"
        );
        assert_eq!(
            submit(&mut app, "/auto-compact 1.5m"),
            (
                Some(1_500_000),
                "Conversations are compacted when a model call's input reaches 1,500,000 tokens \
                 or 90% of the model's context window, whichever is lower."
                    .to_owned(),
                String::new()
            )
        );
        assert_eq!(
            submit(&mut app, "/auto-compact default"),
            (None, UNSET.to_owned(), String::new())
        );
    });
}
