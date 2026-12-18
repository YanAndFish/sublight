use super::*;

fn cli(expected_seconds: Option<u64>) -> Cli {
    Cli {
        for_call: "call-1".to_owned(),
        mode: CliMode::Wait,
        command: "npm run build".to_owned(),
        task: String::new(),
        expected_seconds,
        started_ms: 0,
        deadline_ms: 0,
    }
}

fn snapshot(output: &str, is_alt_screen_active: bool) -> LongRunningShellCommandSnapshot {
    LongRunningShellCommandSnapshot {
        output: output.to_owned(),
        cursor: CURSOR_MARKER.to_owned(),
        command_id: "blk-1".to_owned(),
        is_alt_screen_active,
        ..Default::default()
    }
}

#[test]
fn the_task_names_the_command_and_how_long_it_was_expected_to_take() {
    assert_eq!(
        task_text(&cli(Some(330))),
        "Task: Wait for this command to end.\n\nCommand:\nnpm run build\n\nExpected to take: 5 min \
         30 s"
    );
    assert_eq!(
        task_text(&cli(None)),
        "Task: Wait for this command to end.\n\nCommand:\nnpm run build"
    );
    let with_task = Cli {
        task: "Answer the prompts with the defaults.".to_owned(),
        ..cli(None)
    };
    assert!(task_text(&with_task).starts_with("Task: Answer the prompts with the defaults.\n\n"));
}

#[test]
fn the_state_shows_the_three_timers_and_the_output_with_the_cursor_marked() {
    let timers = Timers {
        running: Some(Duration::from_secs(3_725)),
        expected: Some(Duration::from_secs(600)),
        unchanged: Some(Duration::from_secs(42)),
    };

    assert_eq!(
        state_text(&snapshot("Compiling…\n> <|cursor|>\n\n", false), &timers),
        "The command is still running.\nRunning for: 1 h 2 min 5 s\nExpected to take: 10 min\n\
         Output unchanged for: 42 s\nOutput so far, with `<|cursor|>` where the cursor is:\n\
         Compiling…\n> <|cursor|>"
    );
}

#[test]
fn the_state_leaves_out_the_timers_the_stored_times_cannot_tell() {
    assert_eq!(
        state_text(&snapshot("", false), &Timers::default()),
        "The command is still running.\nIt has printed nothing yet."
    );
    assert_eq!(
        state_text(
            &snapshot("top - 12:00 <|cursor|>", true),
            &Timers {
                running: Some(Duration::ZERO),
                ..Timers::default()
            }
        ),
        "The command is still running.\nRunning for: 0 s\nIt shows a full-screen program. Its \
         screen, with `<|cursor|>` where the cursor is:\ntop - 12:00 <|cursor|>"
    );
}

#[test]
fn a_snapshot_with_another_cursor_marker_shows_the_usual_one() {
    let snapshot = LongRunningShellCommandSnapshot {
        output: "$ [CURSOR]".to_owned(),
        cursor: "[CURSOR]".to_owned(),
        ..Default::default()
    };

    assert!(
        state_text(&snapshot, &Timers::default()).ends_with(":\n$ <|cursor|>"),
        "{}",
        state_text(&snapshot, &Timers::default())
    );
    assert_eq!(unmarked_output(&snapshot), "$");
}

#[test]
fn output_without_the_marker_is_shown_without_naming_it() {
    assert!(
        state_text(&snapshot("plain output", false), &Timers::default())
            .ends_with("\nOutput so far:\nplain output")
    );
}
