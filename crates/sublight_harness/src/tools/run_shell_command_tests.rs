use api::message::tool_call::run_shell_command::WaitUntilCompleteValue;
use api::message::tool_call::{RunShellCommand, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::run_shell_command_result::{Result as Ran, TerminalBusy};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::TOOL;

fn object(arguments: Value) -> Map<String, Value> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    arguments
}

fn parsed(arguments: Value) -> Result<RunShellCommand, String> {
    match (TOOL.parse)(&object(arguments))? {
        Action::RunShellCommand(command) => Ok(command),
        other => panic!("expected RunShellCommand, got {other:?}"),
    }
}

#[allow(deprecated)]
fn result(command: &str, ran: Ran) -> Outcome {
    Outcome::RunShellCommand(api::RunShellCommandResult {
        command: command.to_owned(),
        result: Some(ran),
        output: String::new(),
        exit_code: 0,
    })
}

fn finished(output: &str, exit_code: i32) -> api::ShellCommandFinished {
    api::ShellCommandFinished {
        output: output.to_owned(),
        exit_code,
        command_id: "blk-1".to_owned(),
        start_ts: None,
        finish_ts: None,
    }
}

fn snapshot(output: &str) -> api::LongRunningShellCommandSnapshot {
    api::LongRunningShellCommandSnapshot {
        output: output.to_owned(),
        cursor: "<|cursor|>".to_owned(),
        command_id: "blk-1".to_owned(),
        ..Default::default()
    }
}

fn rendered(outcome: &Outcome, arguments: Value) -> String {
    (TOOL.render)(outcome, &object(arguments)).expect("a RunShellCommand result renders")
}

#[test]
fn the_model_sees_a_command_with_an_optional_pager_flag_and_duration() {
    assert_eq!(TOOL.name, "run_shell_command");
    assert_eq!(TOOL.declared_as, api::ToolType::RunShellCommand);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["command"]));
    let properties = schema["properties"].as_object().unwrap();
    let mut names: Vec<_> = properties.keys().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["command", "expected_duration_seconds", "uses_pager"],
        "nothing about risk, and nothing only a server would use"
    );
    assert_eq!(properties["command"]["type"], "string");
    assert_eq!(properties["uses_pager"]["type"], "boolean");
    assert_eq!(properties["expected_duration_seconds"]["type"], "integer");
    assert_eq!(properties["expected_duration_seconds"]["minimum"], 1);
    assert_eq!(properties["expected_duration_seconds"]["maximum"], 3600);
}

#[test]
fn the_description_covers_the_session_input_pagers_busy_terminal_and_the_shell() {
    for needed in [
        "stays in effect for later commands",
        "may be asked to approve",
        "Never run a command that waits for input",
        "You cannot write to a running command",
        "Set `uses_pager` only",
        "`expected_duration_seconds`",
        "the terminal is busy",
        "`read_command_output` rather than sending it again",
        "prefer the dedicated tools",
        "no `exit`, `logout` or `exec`, and no `set -e`",
    ] {
        assert!(TOOL.description.contains(needed), "{needed}");
    }
}

#[test]
fn every_command_goes_out_risky_not_read_only_and_waiting_until_complete() {
    for arguments in [
        json!({ "command": "ls" }),
        json!({ "command": "less README", "uses_pager": true }),
        json!({ "command": "cargo build", "uses_pager": false, "expected_duration_seconds": 900 }),
        json!({ "command": "true", "uses_pager": null, "expected_duration_seconds": null }),
    ] {
        let command = parsed(arguments.clone()).unwrap();
        assert!(command.is_risky, "{arguments}");
        assert!(!command.is_read_only, "{arguments}");
        assert_eq!(
            command.wait_until_complete_value,
            Some(WaitUntilCompleteValue::WaitUntilComplete(true)),
            "{arguments}"
        );
        assert_eq!(command.risk_category, 0, "{arguments}");
        assert!(command.citations.is_empty(), "{arguments}");
    }
}

#[test]
fn the_model_cannot_set_the_risk_flags() {
    for flag in [
        "is_risky",
        "is_read_only",
        "risk_category",
        "wait_until_complete",
    ] {
        for value in [json!(false), json!(true), json!(1)] {
            let mut arguments = json!({ "command": "rm -rf build" });
            arguments[flag] = value.clone();

            let error = parsed(arguments).expect_err(flag);

            assert_eq!(
                error,
                format!(
                    "`{flag}` is not an argument of this tool, which takes only `command`, \
                     `uses_pager` and `expected_duration_seconds`"
                ),
                "{flag}: {value}"
            );
        }
    }
}

#[test]
fn the_command_and_the_pager_flag_go_out_as_given() {
    let command = parsed(json!({ "command": "git log -3", "uses_pager": true })).unwrap();
    assert_eq!(command.command, "git log -3");
    assert!(command.uses_pager);
    let command = parsed(json!({ "command": " echo hi\n" })).unwrap();
    assert_eq!(command.command, " echo hi\n");
    assert!(!command.uses_pager, "no pager unless asked");
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({}), "`command` is missing"),
        (
            json!({ "command": "" }),
            "`command` must be a non-empty string",
        ),
        (
            json!({ "command": " \n" }),
            "`command` must be a non-empty string",
        ),
        (
            json!({ "command": ["ls"] }),
            "`command` must be a non-empty string",
        ),
        (
            json!({ "command": "ls", "uses_pager": "yes" }),
            "`uses_pager` must be true or false",
        ),
        (
            json!({ "command": "ls", "expected_duration_seconds": 0 }),
            "`expected_duration_seconds` must be a whole number of seconds from 1 to 3600",
        ),
        (
            json!({ "command": "ls", "expected_duration_seconds": 3601 }),
            "from 1 to 3600",
        ),
        (
            json!({ "command": "ls", "expected_duration_seconds": -5 }),
            "from 1 to 3600",
        ),
        (
            json!({ "command": "ls", "expected_duration_seconds": 2.5 }),
            "from 1 to 3600",
        ),
        (
            json!({ "command": "ls", "expected_duration_seconds": "600" }),
            "from 1 to 3600",
        ),
        (
            json!({ "command": "ls", "why": "to list" }),
            "`why` is not an argument of this tool",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
    assert!(parsed(json!({ "command": "ls", "expected_duration_seconds": 1 })).is_ok());
    assert!(parsed(json!({ "command": "ls", "expected_duration_seconds": 3600 })).is_ok());
}

#[test]
fn a_finished_command_reads_as_its_exit_code_and_output() {
    assert_eq!(
        rendered(
            &result("echo hello", Ran::CommandFinished(finished("hello\n", 0))),
            json!({ "command": "echo hello" })
        ),
        "Exit code: 0\nOutput:\nhello"
    );
}

#[test]
fn a_running_command_reads_as_its_snapshot() {
    let text = rendered(
        &result(
            "npm run dev",
            Ran::LongRunningCommandSnapshot(snapshot("listening on 3000")),
        ),
        json!({ "command": "npm run dev" }),
    );

    assert_eq!(
        text,
        "The command was still running when this result was taken.\nCommand id: blk-1\nOutput so \
         far:\nlistening on 3000\n\nYou have no tool that writes input to a running command. To \
         keep waiting for it, call `read_command_output` with this command id. Until it ends the \
         terminal is busy: do not send it again, and do not start another command. If it is \
         waiting for input, tell the user: once this turn has ended, they can type into it \
         themselves."
    );
}

#[test]
fn a_command_the_user_edited_says_what_ran() {
    let arguments = json!({ "command": "rm -rf build" });
    let edited = "The user edited the command before it ran. It ran as:\nrm -rf build/tmp\n\n";

    assert_eq!(
        rendered(
            &result("rm -rf build/tmp", Ran::CommandFinished(finished("", 0))),
            arguments.clone()
        ),
        format!("{edited}Exit code: 0\nThe command printed nothing.")
    );
    assert!(
        rendered(
            &result(
                "rm -rf build/tmp",
                Ran::LongRunningCommandSnapshot(snapshot(""))
            ),
            arguments.clone()
        )
        .starts_with(edited)
    );
}

#[test]
fn an_edit_is_claimed_only_when_the_stored_arguments_show_what_was_sent() {
    let ran = result("ls -la", Ran::CommandFinished(finished("", 0)));

    assert_eq!(
        (TOOL.render)(&ran, &Map::new()).unwrap(),
        "Exit code: 0\nThe command printed nothing.",
        "arguments that no longer parse prove nothing"
    );
    assert_eq!(
        rendered(&ran, json!({ "command": "ls -la" })),
        "Exit code: 0\nThe command printed nothing."
    );
    assert_eq!(
        rendered(
            &result("", Ran::CommandFinished(finished("", 0))),
            json!({ "command": "ls -la" })
        ),
        "Exit code: 0\nThe command printed nothing.",
        "a result that names no command"
    );
}

#[test]
fn a_busy_terminal_names_the_running_command_and_says_to_wait_for_it() {
    let busy = |id: &str| {
        result(
            "cargo test",
            Ran::TerminalBusy(TerminalBusy {
                running_command_id: id.to_owned(),
            }),
        )
    };

    assert_eq!(
        rendered(&busy("blk-9"), json!({ "command": "cargo test" })),
        "Not run: another command is still running in the terminal, which runs one command at a \
         time.\nCommand id: blk-9\nWait for that command to end with `read_command_output` and \
         this id, or tell the user. Do not send this command again until it has ended."
    );
    assert_eq!(
        rendered(&busy(""), json!({ "command": "cargo test" })),
        "Not run: another command is still running in the terminal, which runs one command at a \
         time.\nWait for that command to end with `read_command_output`, or tell the user. Do not \
         send this command again until it has ended."
    );
}

#[test]
fn a_denied_command_says_it_did_not_run() {
    let denied = |reason| {
        result(
            "curl example.com",
            Ran::PermissionDenied(api::PermissionDenied { reason }),
        )
    };

    assert_eq!(
        rendered(
            &denied(Some(api::permission_denied::Reason::DenylistedCommand(()))),
            json!({ "command": "curl example.com" })
        ),
        "Not run: the command matches the user's denylist of commands the agent may not run. Do \
         not try another command that does the same; tell the user instead."
    );
    assert_eq!(
        rendered(&denied(None), json!({ "command": "curl example.com" })),
        "Not run: permission to run the command was denied."
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
    assert_eq!(
        (TOOL.render)(
            &Outcome::ReadShellCommandOutput(api::ReadShellCommandOutputResult::default()),
            &Map::new()
        ),
        None
    );
    let empty = Outcome::RunShellCommand(api::RunShellCommandResult::default());
    assert_eq!(
        rendered(&empty, json!({ "command": "ls" })),
        "Error: the command returned no result."
    );
}
