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
         Output unchanged for at least: 42 s\n\
         Output so far, with `<|cursor|>` where the cursor is:\nCompiling…\n> <|cursor|>"
    );
}

fn with_activity(
    since_last_activity: Option<u64>,
    process: Option<(ProcessState, u32)>,
) -> LongRunningShellCommandSnapshot {
    LongRunningShellCommandSnapshot {
        activity: Some(api::LongRunningShellCommandActivity {
            since_last_activity: since_last_activity.map(|seconds| prost_types::Duration {
                seconds: seconds as i64,
                nanos: 0,
            }),
            process: process.map(|(state, live_process_count)| {
                api::long_running_shell_command_activity::ProcessActivity {
                    cpu_time_delta_ms: 1_500,
                    state: state as i32,
                    live_process_count,
                    io_write_bytes_delta: 4_096,
                }
            }),
        }),
        ..snapshot("Waiting for changes…", false)
    }
}

#[test]
fn the_state_shows_the_process_activity_the_client_sampled_after_the_timers() {
    let timers = Timers {
        running: Some(Duration::from_secs(95)),
        ..Timers::default()
    };

    assert_eq!(
        state_text(
            &with_activity(Some(75), Some((ProcessState::Sleeping, 2))),
            &timers
        ),
        "The command is still running.\nRunning for: 1 min 35 s\nProcesses last active: 1 min 15 \
         s ago\nProcess state: sleeping, with 2 live processes\nOutput so far:\nWaiting for \
         changes…"
    );
    for (process, line) in [
        ((ProcessState::Running, 1), "running, with 1 live process"),
        (
            (ProcessState::DiskWait, 3),
            "waiting on disk, with 3 live processes",
        ),
        ((ProcessState::Stopped, 1), "stopped, with 1 live process"),
        (
            (ProcessState::Zombie, 1),
            "exited, not yet reaped, with 1 live process",
        ),
        (
            (ProcessState::Unknown, 0),
            "unknown, with no live processes",
        ),
        (
            (ProcessState::Unspecified, 2),
            "unknown, with 2 live processes",
        ),
    ] {
        let text = state_text(&with_activity(None, Some(process)), &Timers::default());
        assert_eq!(
            text,
            format!(
                "The command is still running.\nProcess state: {line}\nOutput so far:\nWaiting \
                 for changes…"
            ),
            "{process:?}"
        );
    }
    assert_eq!(
        state_text(&with_activity(Some(0), None), &Timers::default()),
        "The command is still running.\nProcesses last active: 0 s ago\nOutput so far:\nWaiting \
         for changes…"
    );
}

#[test]
fn without_process_activity_the_state_says_nothing_of_the_processes() {
    let without = snapshot("Waiting for changes…", false);
    let empty = with_activity(None, None);

    for snapshot in [&without, &empty] {
        assert_eq!(
            state_text(snapshot, &Timers::default()),
            "The command is still running.\nOutput so far:\nWaiting for changes…"
        );
    }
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
