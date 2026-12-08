use std::ops::RangeInclusive;

use api::{LongRunningShellCommandSnapshot, ShellCommandFinished};
use warp_multi_agent_api as api;

use super::{COMMAND_ID_LINE, finished, still_running};

const WAITING_ADVICE: &str = "\n\nYou have no tool that writes input to a running command. To keep \
                              waiting for it, call `read_command_output` with this command id. \
                              Until it ends the terminal is busy: do not send it again, and do not \
                              start another command. If it is waiting for input, tell the user: \
                              once this turn has ended, they can type into it themselves.";

fn ended(exit_code: i32, output: &str) -> String {
    finished(&ShellCommandFinished {
        output: output.to_owned(),
        exit_code,
        command_id: "blk-1".to_owned(),
        start_ts: None,
        finish_ts: None,
    })
}

fn snapshot(output: &str, cursor: &str, is_alt_screen_active: bool) -> String {
    still_running(&LongRunningShellCommandSnapshot {
        output: output.to_owned(),
        cursor: cursor.to_owned(),
        command_id: "blk-7".to_owned(),
        is_alt_screen_active,
        ..Default::default()
    })
}

/// `line00001` and so on, joined by newlines: each line is 10 bytes with its newline.
fn numbered_lines(numbers: RangeInclusive<u32>) -> String {
    let lines: Vec<String> = numbers.map(|n| format!("line{n:05}")).collect();
    lines.join("\n")
}

/// The id a reader finds on the line that starts with [`COMMAND_ID_LINE`].
fn command_id(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.strip_prefix(COMMAND_ID_LINE))
}

#[test]
fn a_finished_command_gives_its_exit_code_and_output() {
    assert_eq!(
        ended(0, "a.txt\nb.txt\n\n"),
        "Exit code: 0\nOutput:\na.txt\nb.txt"
    );
    assert_eq!(
        ended(2, "ls: nope: No such file or directory\n"),
        "Exit code: 2\nOutput:\nls: nope: No such file or directory"
    );
}

#[test]
fn a_finished_command_without_output_says_so() {
    assert_eq!(ended(0, ""), "Exit code: 0\nThe command printed nothing.");
    assert_eq!(
        ended(1, " \n\n"),
        "Exit code: 1\nThe command printed nothing."
    );
}

#[test]
fn exit_code_130_says_the_user_most_likely_interrupted_it() {
    assert_eq!(
        ended(130, "^C\n"),
        "Exit code: 130\nThe user most likely interrupted this command. Do not run it again on \
         your own: ask the user whether it is still needed.\nOutput:\n^C"
    );
    assert!(!ended(1, "").contains("interrupted"));
}

#[test]
fn output_within_the_cap_is_shown_whole() {
    let output = "x".repeat(30_000);

    assert_eq!(
        ended(0, &output),
        format!("Exit code: 0\nOutput:\n{output}")
    );
}

#[test]
fn longer_output_keeps_both_ends_cut_at_line_breaks_and_counts_the_middle() {
    let output = numbered_lines(1..=10_000);

    assert_eq!(
        ended(0, &output),
        format!(
            "Exit code: 0\nOutput:\n{}\n[7000 lines (70000 bytes) left out here]\n{}",
            numbered_lines(1..=1_000),
            numbered_lines(8_001..=10_000)
        )
    );
}

#[test]
fn blank_lines_just_before_the_cut_are_kept() {
    let output = format!("{}\n\n\n\n{}", "h".repeat(9_997), "t".repeat(20_000));

    assert_eq!(
        ended(0, &output),
        format!(
            "Exit code: 0\nOutput:\n{}\n\n\n[1 line (1 byte) left out here]\n{}",
            "h".repeat(9_997),
            "t".repeat(20_000)
        )
    );
}

#[test]
fn a_single_line_longer_than_the_cap_is_cut_inside_it() {
    let output = format!("{}\nend", "y".repeat(50_000));

    assert_eq!(
        ended(0, &output),
        format!(
            "Exit code: 0\nOutput:\n{}\n[20004 bytes left out here]\n{}\nend",
            "y".repeat(10_000),
            "y".repeat(19_996)
        )
    );
}

#[test]
fn a_cut_never_splits_a_character() {
    // The leading "a" puts every two-byte "é" across an even offset, where both cuts fall.
    let output = format!("a{}", "é".repeat(30_000));

    assert_eq!(
        ended(0, &output),
        format!(
            "Exit code: 0\nOutput:\na{}\n[30002 bytes left out here]\n{}",
            "é".repeat(4_999),
            "é".repeat(10_000)
        )
    );
}

#[test]
fn one_byte_over_the_cap_leaves_out_one_byte_or_the_character_across_the_cut() {
    assert_eq!(
        ended(0, &"x".repeat(30_001)),
        format!(
            "Exit code: 0\nOutput:\n{}\n[1 byte left out here]\n{}",
            "x".repeat(10_000),
            "x".repeat(20_000)
        )
    );
    assert_eq!(
        ended(0, &format!("a{}", "é".repeat(15_000))),
        format!(
            "Exit code: 0\nOutput:\na{}\n[2 bytes left out here]\n{}",
            "é".repeat(4_999),
            "é".repeat(10_000)
        )
    );
}

#[test]
fn a_line_break_that_would_waste_most_of_an_end_is_not_cut_at() {
    let output = format!("start\n{}\nend", "w".repeat(40_000));

    assert_eq!(
        ended(0, &output),
        format!(
            "Exit code: 0\nOutput:\nstart\n{}\n[10010 bytes left out here]\n{}\nend",
            "w".repeat(9_994),
            "w".repeat(19_996)
        )
    );
}

#[test]
fn a_running_command_names_its_id_on_a_line_of_its_own_and_shows_its_output() {
    let text = snapshot(
        "Compiling foo\nCompiling bar\n<|cursor|>\n\n",
        "<|cursor|>",
        false,
    );

    assert_eq!(
        text,
        format!(
            "The command was still running when this result was taken.\nCommand id: blk-7\n\
             Output so far:\nCompiling foo\nCompiling bar{WAITING_ADVICE}"
        )
    );
    assert_eq!(command_id(&text), Some("blk-7"));
}

#[test]
fn the_cursor_marker_is_removed_whatever_the_snapshot_names_it() {
    assert!(snapshot("Password: <|cursor|>", "", false).contains("\nPassword:\n"));
    assert!(snapshot("Password: [[c]]", "[[c]]", false).contains("\nPassword:\n"));
}

#[test]
fn a_full_screen_program_shows_its_current_screen() {
    let text = snapshot("  PID COMMAND\n  1 launchd", "<|cursor|>", true);

    assert!(
        text.contains(
            "\nIt shows a full-screen program. Its current screen:\n  PID COMMAND\n  1 launchd\n\n"
        ),
        "{text}"
    );
}

#[test]
fn a_running_command_that_printed_nothing_says_so() {
    assert_eq!(
        snapshot("<|cursor|>", "<|cursor|>", false),
        format!(
            "The command was still running when this result was taken.\nCommand id: blk-7\n\
             It had printed nothing yet.{WAITING_ADVICE}"
        )
    );
}

#[test]
fn a_long_snapshot_is_capped_like_finished_output() {
    // 30,000 lines of "z": the first 5,000 fill the start's 10,000 bytes, and the last 10,000 the
    // end's 20,000 less the final newline, which the text drops.
    let output = "z\n".repeat(30_000);

    let text = snapshot(&output, "<|cursor|>", false);

    let shown = text
        .split_once("Output so far:\n")
        .and_then(|(_, rest)| rest.split_once("\n\nYou have no tool"))
        .unwrap()
        .0;
    assert_eq!(
        shown,
        format!(
            "{}\n[15000 lines (30000 bytes) left out here]\n{}",
            ["z"; 5_000].join("\n"),
            ["z"; 10_000].join("\n")
        )
    );
}
