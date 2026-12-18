use api::message::tool_call::read_shell_command_output::Delay;
use api::message::tool_call::{ReadShellCommandOutput, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::read_shell_command_output_result::Result as Read;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::TOOL;

fn object(arguments: Value) -> Map<String, Value> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    arguments
}

fn parsed(arguments: Value) -> Result<ReadShellCommandOutput, String> {
    match (TOOL.parse)(&object(arguments))? {
        Action::ReadShellCommandOutput(read) => Ok(read),
        other => panic!("expected ReadShellCommandOutput, got {other:?}"),
    }
}

fn seconds(seconds: i64) -> Option<Delay> {
    Some(Delay::Duration(prost_types::Duration { seconds, nanos: 0 }))
}

fn result(read: Option<Read>) -> Outcome {
    Outcome::ReadShellCommandOutput(api::ReadShellCommandOutputResult {
        command: "npm run dev".to_owned(),
        result: read,
    })
}

fn rendered(outcome: &Outcome, arguments: Value) -> String {
    (TOOL.render)(outcome, &object(arguments)).expect("a ReadShellCommandOutput result renders")
}

fn not_found() -> Outcome {
    result(Some(Read::Error(api::ShellCommandError {
        r#type: Some(api::shell_command_error::Type::CommandNotFound(())),
    })))
}

#[test]
fn the_model_sees_a_command_id_and_an_optional_wait() {
    assert_eq!(TOOL.name, "read_command_output");
    assert_eq!(TOOL.declared_as, api::ToolType::ReadShellCommandOutput);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["command_id"]));
    assert_eq!(schema["properties"]["command_id"]["type"], "string");
    assert_eq!(schema["properties"]["wait_seconds"]["type"], "integer");
    assert_eq!(schema["properties"]["wait_seconds"]["minimum"], 0);
}

#[test]
fn the_description_says_where_the_id_comes_from_and_what_each_wait_does() {
    for needed in [
        "as a result gave it, on a `Command id:` line or in its text",
        "Leave out `wait_seconds` to wait until the command ends, for up to 120 seconds",
        "`wait_seconds: 0` returns the output so far at once",
        "120 at most, and returns as soon as the command ends",
        "cannot send input",
    ] {
        assert!(TOOL.description.contains(needed), "{needed}");
    }
}

#[test]
fn leaving_out_the_wait_waits_until_the_command_ends() {
    for arguments in [
        json!({ "command_id": "blk-1" }),
        json!({ "command_id": "blk-1", "wait_seconds": null }),
    ] {
        assert_eq!(
            parsed(arguments.clone()),
            Ok(ReadShellCommandOutput {
                command_id: "blk-1".to_owned(),
                delay: Some(Delay::OnCompletion(())),
            }),
            "{arguments}"
        );
    }
}

#[test]
fn a_wait_in_seconds_goes_out_capped_at_120() {
    let delay = |wait: Value| {
        parsed(json!({ "command_id": "blk-1", "wait_seconds": wait }))
            .unwrap()
            .delay
    };

    assert_eq!(delay(json!(0)), seconds(0), "0 returns at once");
    assert_eq!(delay(json!(30)), seconds(30));
    assert_eq!(delay(json!(120)), seconds(120));
    assert_eq!(delay(json!(121)), seconds(120));
    assert_eq!(delay(json!(u64::MAX)), seconds(120));
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({}), "`command_id` is missing"),
        (
            json!({ "command_id": "" }),
            "`command_id` must be a non-empty string",
        ),
        (
            json!({ "command_id": " " }),
            "`command_id` must be a non-empty string",
        ),
        (
            json!({ "command_id": 7 }),
            "`command_id` must be a non-empty string",
        ),
        (
            json!({ "command_id": "blk-1", "wait_seconds": -1 }),
            "`wait_seconds` must be a whole number of seconds, 0 or more",
        ),
        (
            json!({ "command_id": "blk-1", "wait_seconds": 1.5 }),
            "`wait_seconds` must be a whole number of seconds, 0 or more",
        ),
        (
            json!({ "command_id": "blk-1", "wait_seconds": "10" }),
            "`wait_seconds` must be a whole number of seconds, 0 or more",
        ),
        (
            json!({ "command_id": "blk-1", "wait": 10 }),
            "`wait` is not an argument of this tool, which takes only `command_id` and \
             `wait_seconds`",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

#[test]
fn a_finished_or_running_command_reads_like_a_command_result() {
    let finished = api::ShellCommandFinished {
        output: "bye\n".to_owned(),
        exit_code: 130,
        command_id: "blk-1".to_owned(),
        start_ts: None,
        finish_ts: None,
    };
    let snapshot = api::LongRunningShellCommandSnapshot {
        output: "still listening<|cursor|>".to_owned(),
        cursor: "<|cursor|>".to_owned(),
        command_id: "blk-1".to_owned(),
        is_preempted: true,
        ..Default::default()
    };
    let arguments = json!({ "command_id": "blk-1" });

    assert_eq!(
        rendered(
            &result(Some(Read::CommandFinished(finished))),
            arguments.clone()
        ),
        "Exit code: 130\nThe user most likely interrupted this command. Do not run it again on \
         your own: ask the user whether it is still needed.\nOutput:\nbye"
    );
    assert_eq!(
        rendered(
            &result(Some(Read::LongRunningCommandSnapshot(snapshot))),
            arguments
        ),
        "The command was still running when this result was taken.\nCommand id: blk-1\nOutput so \
         far:\nstill listening\n\nYou have no tool that writes input to a running command. To \
         keep waiting for it, call `read_command_output` with this command id. Until it ends the \
         terminal is busy: do not send it again, and do not start another command. If it is \
         waiting for input, tell the user: once this turn has ended, they can type into it \
         themselves."
    );
}

#[test]
fn an_unknown_id_is_named_and_not_to_be_read_again() {
    assert_eq!(
        rendered(&not_found(), json!({ "command_id": "blk-x" })),
        "Error: no command in this terminal has the id `blk-x`. Check that the id is copied \
         exactly from the `Command id:` line of the result that gave it. Do not read this id \
         again."
    );
    assert_eq!(
        (TOOL.render)(&not_found(), &Map::new()).unwrap(),
        "Error: no command in this terminal has the id. Check that the id is copied exactly \
         from the `Command id:` line of the result that gave it. Do not read this id again.",
        "arguments that no longer parse name no id"
    );
}

#[test]
fn every_other_result_says_the_read_failed() {
    assert_eq!(
        rendered(
            &result(Some(Read::Error(api::ShellCommandError { r#type: None }))),
            json!({ "command_id": "blk-1" })
        ),
        "Error: the command's output could not be read."
    );
    assert_eq!(
        rendered(&result(None), json!({ "command_id": "blk-1" })),
        "Error: the read returned no result."
    );
    let run = Outcome::RunShellCommand(api::RunShellCommandResult::default());
    assert_eq!((TOOL.render)(&run, &Map::new()), None);
}

#[test]
fn a_read_without_a_result_says_the_command_may_still_be_running() {
    let no_result = TOOL.no_result;

    assert_eq!(
        no_result(&object(json!({ "command_id": "blk-1" }))),
        "The read of command `blk-1` was cancelled before it returned a result, for example \
         because the user sent a new message or the app restarted. The command may still be \
         running, or it may have ended. Check with `read_command_output` with `command_id` \
         `blk-1` and `wait_seconds` 0 before you assume either."
    );
    assert_eq!(
        no_result(&Map::new()),
        "The read was cancelled before it returned a result, for example because the user sent \
         a new message or the app restarted. The command may still be running, or it may have \
         ended. Check with `read_command_output` and `wait_seconds` 0 before you assume either."
    );
}
