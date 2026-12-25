use api::message::tool_call::read_shell_command_output::Delay;
use api::message::tool_call::write_to_long_running_shell_command::mode::Mode as WriteMode;
use api::message::tool_call::{
    ReadShellCommandOutput, TransferShellCommandControlToUser, WriteToLongRunningShellCommand,
};
use serde_json::json;

use super::*;

const COMMAND_ID: &str = "blk-1";

fn every_tool() -> Vec<i32> {
    [
        api::ToolType::WriteToLongRunningShellCommand,
        api::ToolType::ReadShellCommandOutput,
        api::ToolType::TransferShellCommandControlToUser,
    ]
    .iter()
    .map(|tool| *tool as i32)
    .collect()
}

fn call(name: &str, arguments: &str) -> ModelCall {
    ModelCall {
        id: format!("call_{name}"),
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    }
}

/// What the one call `name` with `arguments` does, offered every tool.
fn step(name: &str, arguments: &str) -> Result<Action, Vec<String>> {
    check(
        &offered(&every_tool()),
        &[call(name, arguments)],
        None,
        COMMAND_ID,
    )
    .map_err(|rejected| rejected.texts)
}

/// What the client does for the one call `name` with `arguments`.
fn acting(name: &str, arguments: &str) -> Action {
    step(name, arguments).unwrap_or_else(|texts| panic!("expected an action, got {texts:?}"))
}

/// The bytes and mode of the write the one call `name` with `arguments` sends.
fn written(name: &str, arguments: &str) -> (Vec<u8>, WriteMode) {
    match acting(name, arguments) {
        Action::WriteToLongRunningShellCommand(WriteToLongRunningShellCommand {
            input,
            mode:
                Some(api::message::tool_call::write_to_long_running_shell_command::Mode {
                    mode: Some(mode),
                }),
            command_id,
        }) => {
            assert_eq!(command_id, COMMAND_ID);
            (input, mode)
        }
        other => panic!("expected a write, got {other:?}"),
    }
}

#[test]
fn the_tools_offered_follow_what_the_client_declares_for_the_cli_agent() {
    let names = |declared: &[api::ToolType]| -> Vec<&str> {
        let declared: Vec<i32> = declared.iter().map(|tool| *tool as i32).collect();
        offered(&declared).iter().map(|tool| tool.name).collect()
    };

    assert_eq!(
        names(&[
            api::ToolType::WriteToLongRunningShellCommand,
            api::ToolType::ReadShellCommandOutput,
            api::ToolType::TransferShellCommandControlToUser,
            api::ToolType::Grep,
        ]),
        [
            "write_line",
            "write_text",
            "press_keys",
            "read_output",
            "hand_over_to_user",
        ]
    );
    assert_eq!(
        names(&[api::ToolType::ReadShellCommandOutput]),
        ["read_output"]
    );
    assert!(names(&[]).is_empty());
    assert!(can_read(&every_tool()));
    assert!(!can_read(&[
        api::ToolType::WriteToLongRunningShellCommand as i32
    ]));
}

#[test]
fn every_definition_names_its_tool_and_requires_what_the_tool_requires() {
    let definitions = definitions(&offered(&every_tool()));
    let required: Vec<_> = definitions
        .iter()
        .map(|definition| {
            (
                definition.name,
                definition.parameters["required"].clone(),
                definition.parameters["type"].clone(),
            )
        })
        .collect();

    assert_eq!(
        required,
        [
            ("write_line", json!(["text"]), json!("object")),
            ("write_text", json!(["text"]), json!("object")),
            ("press_keys", json!(["keys"]), json!("object")),
            ("read_output", Value::Null, json!("object")),
            ("hand_over_to_user", json!(["reason"]), json!("object")),
        ]
    );
}

#[test]
fn a_line_is_typed_with_enter_as_raw_bytes_and_a_text_is_pasted_in_block_mode() {
    assert_eq!(
        written("write_line", r#"{"text": "yes"}"#),
        (b"yes\r".to_vec(), WriteMode::Raw(()))
    );
    assert_eq!(
        written("write_line", r#"{"text": ""}"#),
        (b"\r".to_vec(), WriteMode::Raw(())),
        "an empty line presses Enter alone"
    );
    assert_eq!(
        written("write_text", r#"{"text": "def f():\n    return 1\n"}"#),
        (b"def f():\n    return 1\n".to_vec(), WriteMode::Block(()))
    );
}

#[test]
fn every_key_name_sends_its_bytes_in_raw_mode() {
    let table: [(&str, &[u8]); 14] = [
        ("enter", b"\r"),
        ("tab", b"\t"),
        ("esc", b"\x1b"),
        ("space", b" "),
        ("backspace", b"\x7f"),
        ("delete", b"\x1b[3~"),
        ("up", b"\x1b[A"),
        ("down", b"\x1b[B"),
        ("right", b"\x1b[C"),
        ("left", b"\x1b[D"),
        ("home", b"\x1b[H"),
        ("end", b"\x1b[F"),
        ("pageup", b"\x1b[5~"),
        ("pagedown", b"\x1b[6~"),
    ];
    for (name, bytes) in table {
        for spelled in [name.to_owned(), name.to_uppercase()] {
            assert_eq!(
                written("press_keys", &json!({ "keys": [spelled] }).to_string()),
                (bytes.to_vec(), WriteMode::Raw(())),
                "{spelled}"
            );
        }
    }
    for (offset, letter) in ('a'..='z').enumerate() {
        let control = u8::try_from(offset).unwrap() + 1;
        for spelled in [
            format!("ctrl-{letter}"),
            format!("Ctrl-{}", letter.to_ascii_uppercase()),
        ] {
            assert_eq!(
                written("press_keys", &json!({ "keys": [spelled] }).to_string()),
                (vec![control], WriteMode::Raw(())),
                "{spelled}"
            );
        }
    }
}

#[test]
fn keys_that_name_no_key_are_typed_as_they_are_in_order() {
    assert_eq!(
        written(
            "press_keys",
            r#"{"keys": ["q", "down", "Ctrl-C", "ctrl-1", "entered", "é", "ctrl-ab"]}"#
        ),
        (
            [
                &b"q"[..],
                b"\x1b[B",
                b"\x03",
                b"ctrl-1",
                b"entered",
                "é".as_bytes(),
                b"ctrl-ab"
            ]
            .concat(),
            WriteMode::Raw(())
        )
    );
}

#[test]
fn press_keys_takes_one_to_sixty_four_non_empty_items() {
    let sixty_four = json!({ "keys": vec!["x"; 64] }).to_string();
    assert_eq!(written("press_keys", &sixty_four).0, vec![b'x'; 64]);

    for arguments in [
        json!({ "keys": vec!["x"; 65] }),
        json!({ "keys": [] }),
        json!({ "keys": [""] }),
        json!({ "keys": "enter" }),
        json!({}),
    ] {
        let texts = step("press_keys", &arguments.to_string()).unwrap_err();
        assert!(
            texts[0].starts_with("Error: `keys") && texts[0].ends_with("send it again."),
            "{arguments}: {texts:?}"
        );
    }
}

#[test]
fn read_output_waits_until_the_end_at_once_or_up_to_two_minutes() {
    let read = |arguments: &str| match acting("read_output", arguments) {
        Action::ReadShellCommandOutput(ReadShellCommandOutput {
            command_id,
            delay: Some(delay),
        }) => {
            assert_eq!(command_id, COMMAND_ID);
            delay
        }
        other => panic!("expected a read, got {other:?}"),
    };
    let seconds = |seconds| Delay::Duration(prost_types::Duration { seconds, nanos: 0 });

    assert_eq!(read("{}"), Delay::OnCompletion(()));
    assert_eq!(read(r#"{"wait_seconds": null}"#), Delay::OnCompletion(()));
    assert_eq!(read(r#"{"wait_seconds": 0}"#), seconds(0));
    assert_eq!(read(r#"{"wait_seconds": 30}"#), seconds(30));
    assert_eq!(read(r#"{"wait_seconds": 600}"#), seconds(120));
    for arguments in [
        r#"{"wait_seconds": -1}"#,
        r#"{"wait_seconds": 1.5}"#,
        r#"{"command_id": "blk-2"}"#,
    ] {
        assert!(step("read_output", arguments).is_err(), "{arguments}");
    }
}

/// The subagent stops by saying so: no tool leaves a running command behind.
#[test]
fn a_hand_over_carries_its_reason_and_there_is_no_finish() {
    assert_eq!(
        acting(
            "hand_over_to_user",
            r#"{"reason": "Enter your SSH passphrase."}"#
        ),
        Action::TransferShellCommandControlToUser(TransferShellCommandControlToUser {
            reason: "Enter your SSH passphrase.".to_owned()
        })
    );
    assert_eq!(
        step("finish", r#"{"summary": "The server is up on port 3000."}"#),
        Err(vec![
            "Error: there is no tool named `finish`. The call was not run. The tools you can call \
             are: write_line, write_text, press_keys, read_output, hand_over_to_user."
                .to_owned()
        ])
    );
    for (name, arguments) in [
        ("hand_over_to_user", "{}"),
        ("hand_over_to_user", r#"{"reason": "  "}"#),
        ("write_text", r#"{"text": ""}"#),
        ("write_line", r#"{"line": "y"}"#),
    ] {
        assert!(step(name, arguments).is_err(), "{name} {arguments}");
    }
}

#[test]
fn a_round_of_more_than_one_call_runs_none_of_them() {
    let calls = [
        call("write_line", r#"{"text": "y"}"#),
        call("read_output", "{}"),
    ];

    let rejected = check(&offered(&every_tool()), &calls, None, COMMAND_ID).unwrap_err();

    assert!(matches!(rejected.cause, Cause::UnusableCalls));
    let one_call = "Not run: this response held 2 tool calls, and a response may hold only one. \
                    None of them ran. Send one call per response: each call acts on the terminal \
                    and has to see what the one before it did.";
    assert_eq!(rejected.texts, [one_call, one_call]);
}

#[test]
fn an_unoffered_tool_a_cut_off_call_and_bad_json_are_not_run() {
    let read_only = offered(&[api::ToolType::ReadShellCommandOutput as i32]);
    let texts = |calls: &[ModelCall], finish_reason| {
        check(&read_only, calls, finish_reason, COMMAND_ID)
            .unwrap_err()
            .texts
    };

    assert_eq!(
        texts(&[call("write_line", r#"{"text": "y"}"#)], None),
        [
            "Error: there is no tool named `write_line`. The call was not run. The tools you can \
          call are: read_output."
        ]
    );
    assert_eq!(
        texts(&[call("read_output", "{}")], Some(FinishReason::Length)),
        [CUT_OFF]
    );
    assert!(texts(&[call("read_output", "{")], None)[0].starts_with("Error: the arguments are"));
}

fn snapshot(output: &str) -> Outcome {
    Outcome::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
        result: Some(
            api::write_to_long_running_shell_command_result::Result::LongRunningCommandSnapshot(
                LongRunningShellCommandSnapshot {
                    output: output.to_owned(),
                    command_id: COMMAND_ID.to_owned(),
                    ..Default::default()
                },
            ),
        ),
    })
}

#[test]
fn a_hand_over_the_user_ended_reads_as_given_back_with_its_state_unless_a_read_shows_it() {
    let hand_over = call("hand_over_to_user", r#"{"reason": "Enter it."}"#);
    let given_back = Outcome::TransferShellCommandControlToUser(
        api::TransferShellCommandControlToUserResult {
            result: Some(
                api::transfer_shell_command_control_to_user_result::Result::LongRunningCommandSnapshot(
                    LongRunningShellCommandSnapshot::default(),
                ),
            ),
        },
    );
    let state = |_: &LongRunningShellCommandSnapshot| "STATE".to_owned();

    assert_eq!(
        result_text(&hand_over, Some(&given_back), state, true),
        "The user has given control of the command back to you."
    );
    assert_eq!(
        result_text(&hand_over, Some(&given_back), state, false),
        "The user has given control of the command back to you.\n\nSTATE"
    );
    assert_eq!(
        result_text(&call("write_line", "{}"), Some(&snapshot("x")), state, true),
        "STATE"
    );
    assert_eq!(
        result_text(&call("write_line", "{}"), None, state, false),
        CANCELLED
    );
    assert_eq!(
        result_text(
            &call("write_line", "{}"),
            Some(&Outcome::Cancel(())),
            state,
            false
        ),
        CANCELLED
    );
}

/// The stored call of the subagent and its result, as a subtask holds them.
fn stored(id: &str, name: &str, arguments: &str, outcome: Option<Outcome>) -> Vec<api::Message> {
    let mut messages = vec![api::Message {
        message: Some(Kind::ToolCall(api::message::ToolCall {
            tool_call_id: id.to_owned(),
            tool: None,
        })),
        server_message_data: ServerData {
            model_call: Some(ModelCall {
                id: format!("model-{id}"),
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            }),
            ..Default::default()
        }
        .encode(),
        ..Default::default()
    }];
    messages.extend(outcome.map(|outcome| api::Message {
        message: Some(Kind::ToolCallResult(api::message::ToolCallResult {
            tool_call_id: id.to_owned(),
            context: None,
            result: Some(outcome),
        })),
        ..Default::default()
    }));
    messages
}

#[test]
fn the_input_sent_lists_each_write_that_reached_the_command_in_order() {
    let finished =
        Outcome::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
            result: Some(
                api::write_to_long_running_shell_command_result::Result::CommandFinished(
                    api::ShellCommandFinished::default(),
                ),
            ),
        });
    let history = [
        stored("1", "read_output", "{}", Some(snapshot("a"))),
        stored("2", "write_line", r#"{"text": "y"}"#, Some(snapshot("b"))),
        stored(
            "3",
            "write_text",
            r#"{"text": "x"}"#,
            Some(Outcome::Cancel(())),
        ),
        stored("4", "write_text", r#"{"text": "never answered"}"#, None),
        stored(
            "5",
            "write_text",
            r#"{"text": "line one\nline two"}"#,
            Some(snapshot("c")),
        ),
        stored("6", "press_keys", r#"{"keys": ["ctrl-c"]}"#, Some(finished)),
    ]
    .concat();

    assert_eq!(
        sent_input(&history).unwrap(),
        "Input sent to the command while it ran, in order:\n\
         - write_line \"y\"\n\
         - write_text \"line one\\nline two\"\n\
         - press_keys [\"ctrl-c\"]"
    );
    assert_eq!(
        sent_input(&stored("1", "read_output", "{}", Some(snapshot("a")))),
        None
    );
}

#[test]
fn the_input_sent_cuts_long_values_and_lists_at_most_twenty_writes() {
    let long = "x".repeat(500);
    let mut history = stored(
        "0",
        "write_text",
        &json!({ "text": long }).to_string(),
        Some(snapshot("a")),
    );
    for index in 1..25 {
        history.extend(stored(
            &index.to_string(),
            "write_line",
            &json!({ "text": index.to_string() }).to_string(),
            Some(snapshot("a")),
        ));
    }

    let sent = sent_input(&history).unwrap();
    let lines: Vec<_> = sent.lines().collect();

    assert_eq!(lines.len(), 1 + 20 + 1);
    assert_eq!(lines[1], format!("- write_text \"{}…", "x".repeat(199)));
    assert_eq!(lines[20], "- write_line \"19\"");
    assert_eq!(lines[21], "- and 5 more");
}

/// One call submits one line. A break at the end of the text says the same as the Enter that
/// follows it; any other would submit a line of its own.
#[test]
fn a_line_is_submitted_once_whatever_line_breaks_its_text_holds() {
    for text in ["y\\n", "y\\r\\n", "y\\r"] {
        assert_eq!(
            written("write_line", &format!(r#"{{"text": "{text}"}}"#)),
            written("write_line", r#"{"text": "y"}"#),
            "{text}"
        );
    }
    assert_eq!(
        written("write_line", r#"{"text": "\n"}"#),
        written("write_line", r#"{"text": ""}"#)
    );
    for text in ["a\\nb", "a\\rb", "a\\nb\\n", "y\\n\\n", "\\ny"] {
        let refused = step("write_line", &format!(r#"{{"text": "{text}"}}"#));
        assert!(
            refused.is_err_and(|texts| texts[0].contains("`write_text`")),
            "{text}"
        );
    }
}
