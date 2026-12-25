//! The compaction commands as a pane's input offers them, and `/auto-compact` as it runs it.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use ai_types::AIConversationId;
use settings::{PublicPreferences, Setting as _};
use tempfile::TempDir;
use warp_core::offline::override_offline;
use warp_features::FeatureFlag;
use warpui::r#async::Timer;
use warpui::{App, SingletonEntity as _, ViewHandle};
use warpui_extras::user_preferences::toml_backed::TomlBackedUserPreferences;

use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::{AIConversation, ConversationDriver};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::native_harness::auto_compact::AutoCompactTokens;
use crate::ai::native_harness::context_window::auto_compact_tokens;
use crate::ai::native_harness::engine::AgentEngine;
use crate::offline_ui::test_util::{open_in_agent_view, record_toasts};
use crate::search::slash_command_menu::StaticCommand;
use crate::search::slash_command_menu::static_commands::commands::{
    AUTO_COMPACT, COMPACT, COMPACT_AND,
};
use crate::settings::AISettings;
use crate::terminal::TerminalView;
use crate::terminal::input::Input;
use crate::terminal::input::slash_command_model::ParsedSlashCommandInput;
use crate::terminal::input::slash_commands::{
    InlineItem, SlashCommandDataSource as _, SlashCommandTrigger,
};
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
    pane_and_conversation(app, driver).0
}

fn pane_and_conversation(
    app: &mut App,
    driver: ConversationDriver,
) -> (ViewHandle<TerminalView>, AIConversationId) {
    let pane = add_window_with_terminal(app, None);
    let id = open_in_agent_view(app, &pane, AIConversation::with_driver(driver));
    (pane, id)
}

fn input_of(app: &App, pane: &ViewHandle<TerminalView>) -> ViewHandle<Input> {
    pane.read(app, |view, _| view.input().clone())
}

/// Types `text` into the pane's input in place of what is there.
fn type_text(app: &mut App, input: &ViewHandle<Input>, text: &str) {
    input.update(app, |input, ctx| {
        input
            .editor()
            .update(ctx, |editor, ctx| editor.set_buffer_text(text, ctx));
    });
}

/// Presses Enter in the pane's input; returns the count set afterwards, the one toast shown and
/// what is left in the input.
fn enter(
    app: &mut App,
    input: &ViewHandle<Input>,
    toasts: &RefCell<Vec<String>>,
) -> (Option<u32>, String, String) {
    toasts.borrow_mut().clear();
    input.update(app, |input, ctx| input.input_enter(ctx));
    let left = input.read(app, |input, ctx| input.buffer_text(ctx));
    let [toast]: [String; 1] = toasts.borrow().clone().try_into().unwrap_or_else(|shown| {
        panic!("expected one toast, got {shown:?} with {left:?} left");
    });
    (app.read(auto_compact_tokens), toast, left)
}

/// Makes a `settings.toml` with `contents` the file the app keeps its settings in, as if it had
/// started with it.
fn start_with_settings_file(app: &mut App, contents: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("settings.toml");
    fs::write(&path, contents).expect("the settings file is written");
    let (preferences, _) = TomlBackedUserPreferences::new(path.clone());
    AutoCompactTokens::read_from_preferences(&preferences);
    PublicPreferences::handle(&*app).update(app, |stored, _| {
        *stored = PublicPreferences::new(Box::new(preferences));
    });
    (dir, path)
}

/// Whether the pane's slash command menu lists `command` and its input takes `typed` as the
/// command.
fn offers(
    app: &App,
    pane: &ViewHandle<TerminalView>,
    command: &StaticCommand,
    typed: &str,
) -> bool {
    let data_source =
        input_of(app, pane).read(app, |input, _| input.slash_command_data_source.clone());
    data_source.read(app, |data_source, ctx| {
        let lists = |items: Vec<InlineItem>| items.iter().any(|item| item.name == command.name);
        let runs = data_source.command_is_active(command, ctx);
        let taken = matches!(
            data_source.parse_input(typed, ctx),
            ParsedSlashCommandInput::SlashCommand(detected) if detected.command.name == command.name
        );
        assert_eq!(taken, runs, "the input takes {typed:?} as the command");
        assert_eq!(
            lists(data_source.ordered_zero_state_commands(ctx)),
            runs,
            "the menu for a lone slash lists it"
        );
        assert_eq!(
            lists(data_source.match_active_commands(command.name.trim_start_matches('/'), ctx)),
            runs,
            "the menu for its name lists it"
        );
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
        let input = input_of(&app, &pane);
        let submit = |app: &mut App, text: &str| {
            type_text(app, &input, text);
            enter(app, &input, &toasts)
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

/// None of these changes announces itself to the pane's input.
#[test]
fn offline_the_command_follows_every_change_of_the_engine_that_answers_the_pane() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let (pane, id) = pane_and_conversation(&mut app, ConversationDriver::Native);
        let change = |app: &mut App, change: fn(&mut AIConversation)| {
            BlocklistAIHistoryModel::handle(&*app).update(app, |history, _| {
                change(history.conversation_mut(&id).expect("the conversation"));
            });
        };
        assert!(!offers_command(&app, &pane));

        change(&mut app, |conversation| {
            conversation.set_server_conversation_token("native-harness:1".to_owned());
        });
        assert!(offers_command(&app, &pane), "the harness answered");

        change(&mut app, |conversation| {
            conversation.set_driver(ConversationDriver::ExternalHarness);
        });
        assert!(!offers_command(&app, &pane), "the external agent took over");

        set_engine(&mut app, AgentEngine::DirectModel);
        assert!(!offers_command(&app, &pane));
        ActiveAgentViewsModel::handle(&app).update(&mut app, |views, ctx| {
            views.unregister_agent_view_controller(pane.id(), ctx);
        });
        assert!(
            offers_command(&app, &pane),
            "a pane that no longer shows the conversation starts a new one"
        );
    });
}

#[test]
fn enter_runs_a_command_typed_before_the_pane_offered_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        let toasts = record_toasts(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let pane = pane_showing(&mut app, ConversationDriver::Native);
        let input = input_of(&app, &pane);
        type_text(&mut app, &input, "/auto-compact 400k");
        // The menu opens for a command it does not know, until its search finds nothing.
        while !input.read(&app, |input, ctx| {
            input.suggestions_mode_model.as_ref(ctx).is_closed()
        }) {
            Timer::after(Duration::from_millis(10)).await;
        }

        set_engine(&mut app, AgentEngine::DirectModel);

        let (count, _, left) = enter(&mut app, &input, &toasts);
        assert_eq!((count, left), (Some(400_000), String::new()));
    });
}

#[test]
fn the_command_does_not_run_where_the_pane_does_not_offer_it() {
    for (offline, driver) in [
        (false, ConversationDriver::Native),
        (true, ConversationDriver::ExternalHarness),
    ] {
        App::test((), |mut app| async move {
            let _offline = override_offline(offline);
            initialize_app_for_terminal_view(&mut app);
            let toasts = record_toasts(&mut app);
            let pane = pane_showing(&mut app, driver);

            let handled = input_of(&app, &pane).update(&mut app, |input, ctx| {
                input.execute_slash_command(
                    &AUTO_COMPACT,
                    Some(&"400k".to_owned()),
                    SlashCommandTrigger::input(),
                    /*is_queued_prompt*/ true,
                    None,
                    None,
                    ctx,
                )
            });

            assert!(!handled, "the text goes on as a prompt; offline: {offline}");
            assert_eq!(app.read(auto_compact_tokens), None);
            assert!(toasts.borrow().is_empty(), "{:?}", toasts.borrow());
        });
    }
}

#[test]
fn the_hint_for_the_argument_appears_once_the_engine_setting_offers_the_command() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let pane = pane_showing(&mut app, ConversationDriver::Native);
        let input = input_of(&app, &pane);
        let hint = |app: &App| {
            input.read(app, |input, ctx| {
                let editor = input.editor().as_ref(ctx);
                editor.placeholder_text("/auto-compact ").map(str::to_owned)
            })
        };
        assert_eq!(hint(&app), None);

        set_engine(&mut app, AgentEngine::DirectModel);

        assert_eq!(
            hint(&app).as_deref(),
            Some("<tokens, such as 400k, or default>")
        );
    });
}

const HAS_ERROR: &str =
    "Could not save the token count: the settings file has an error to fix first.";

#[test]
fn a_settings_file_with_an_error_refuses_the_count_and_keeps_the_text() {
    for contents in [
        "[agents]\nauto_compact_tokens = \"400k\"\n",
        "[agents\nengine = \"direct_model\"\n",
    ] {
        App::test((), |mut app| async move {
            let _offline = override_offline(true);
            let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
            initialize_app_for_terminal_view(&mut app);
            let toasts = record_toasts(&mut app);
            let (_dir, path) = start_with_settings_file(&mut app, contents);
            let pane = pane_showing(&mut app, ConversationDriver::Native);
            let input = input_of(&app, &pane);

            for text in ["/auto-compact 300k", "/auto-compact default"] {
                type_text(&mut app, &input, text);
                assert_eq!(
                    enter(&mut app, &input, &toasts),
                    (None, HAS_ERROR.to_owned(), text.to_owned()),
                    "{contents}"
                );
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        });
    }
}

#[test]
fn a_settings_file_that_cannot_be_written_keeps_the_count_and_the_text() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _settings_file = FeatureFlag::SettingsFile.override_enabled(true);
        initialize_app_for_terminal_view(&mut app);
        let toasts = record_toasts(&mut app);
        let (_dir, path) = start_with_settings_file(&mut app, "");
        let pane = pane_showing(&mut app, ConversationDriver::Native);
        let input = input_of(&app, &pane);
        type_text(&mut app, &input, "/auto-compact 400k");
        let (count, ..) = enter(&mut app, &input, &toasts);
        assert_eq!(count, Some(400_000));
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("auto_compact_tokens = 400000")
        );

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();

        for text in ["/auto-compact 300k", "/auto-compact default"] {
            type_text(&mut app, &input, text);
            assert_eq!(
                enter(&mut app, &input, &toasts),
                (
                    Some(400_000),
                    "Could not save the token count: the settings file could not be written."
                        .to_owned(),
                    text.to_owned()
                )
            );
        }
    });
}
