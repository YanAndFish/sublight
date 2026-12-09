use serde_json::json;

use super::*;
use crate::test_support::{CountingIds, FakeSplitter};

fn grep_parameters() -> Value {
    json!({ "type": "object" })
}

fn grep_parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    Ok(Action::Grep(api::message::tool_call::Grep {
        queries: arguments
            .get("q")
            .map(Value::to_string)
            .into_iter()
            .collect(),
        path: String::new(),
    }))
}

fn grep_render(_: &Outcome, _: &Map<String, Value>) -> Option<String> {
    None
}

/// A tool outside the registry, standing in for a second tool the client declares.
const GREP: Tool = Tool {
    name: "grep",
    declared_as: api::ToolType::Grep,
    one_per_batch: false,
    description: "Searches files.",
    parameters: grep_parameters,
    parse: grep_parse,
    render: grep_render,
    no_result: not_run,
};

const ZSH: ShellKind = ShellKind::Zsh;

fn call(name: &str, arguments: &str) -> ModelCall {
    ModelCall {
        id: format!("call_{name}"),
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    }
}

#[test]
fn a_request_offers_the_tools_its_client_declared() {
    let names = |supported: &[api::ToolType]| -> Vec<&str> {
        let supported: Vec<i32> = supported.iter().map(|tool| *tool as i32).collect();
        offered(&supported).iter().map(|tool| tool.name).collect()
    };

    assert_eq!(
        names(&[api::ToolType::FileGlobV2, api::ToolType::ReadFiles]),
        ["read_files", "file_glob"]
    );
    assert_eq!(
        names(&[api::ToolType::FileGlob]),
        Vec::<&str>::new(),
        "the old file glob is not the one offered"
    );
    assert!(names(&[]).is_empty());
    assert_eq!(
        names(&[
            api::ToolType::ReadShellCommandOutput,
            api::ToolType::RunShellCommand,
            api::ToolType::Grep,
            api::ToolType::ReadFiles,
            api::ToolType::FileGlobV2,
        ]),
        [
            "read_files",
            "grep",
            "file_glob",
            "run_shell_command",
            "read_command_output"
        ],
        "the command tools come after the others"
    );
    assert_eq!(
        names(&[api::ToolType::WriteToLongRunningShellCommand]),
        Vec::<&str>::new()
    );
    assert_eq!(
        names(&[api::ToolType::ApplyFileDiffs]),
        ["edit_files", "create_file"],
        "one declared tool offers both"
    );
    assert_eq!(
        names(&[
            api::ToolType::ApplyFileDiffs,
            api::ToolType::RunShellCommand,
            api::ToolType::ReadFiles,
        ]),
        [
            "read_files",
            "run_shell_command",
            "edit_files",
            "create_file"
        ],
        "the file changing tools come last"
    );
    assert_eq!(
        names(&[
            api::ToolType::AskUserQuestion,
            api::ToolType::ApplyFileDiffs
        ]),
        ["edit_files", "create_file", "ask_user_question"],
        "asking the user comes after everything else"
    );
}

#[test]
fn a_batch_asks_the_user_once() {
    let offered = offered(&[api::ToolType::AskUserQuestion as i32]);
    let ask = |id: &str, question: &str| ModelCall {
        id: id.to_owned(),
        name: "ask_user_question".to_owned(),
        arguments: json!({ "questions": [{ "question": question, "options": ["a", "b"] }] })
            .to_string(),
    };

    assert!(
        check(
            &offered,
            &[ask("call_1", "Which?")],
            None,
            ZSH,
            &FakeSplitter
        )
        .is_ok()
    );
    let errors = check(
        &offered,
        &[ask("call_1", "Which?"), ask("call_2", "And which?")],
        Some(FinishReason::ToolCalls),
        ZSH,
        &FakeSplitter,
    )
    .unwrap_err()
    .texts;

    assert_eq!(
        errors,
        [
            NOT_RUN_WITH_THE_BATCH.to_owned(),
            "Error: a response can hold only one `ask_user_question` call, and this is another \
             one. The call was not run. Send a single `ask_user_question` call that covers all of \
             it."
            .to_owned(),
        ]
    );
}

#[test]
fn a_question_without_a_result_got_no_answer_and_may_be_asked_again() {
    for arguments in [
        r#"{"questions": [{"question": "Which?", "options": ["a", "b"]}]}"#,
        r#"{"questions": "#,
    ] {
        let ask = call("ask_user_question", arguments);
        for missing in [None, Some(&Outcome::Cancel(()))] {
            let text = result_text(&ask, missing);
            assert_ne!(text, CANCELLED);
            assert!(
                text.starts_with("No answer to these questions reached you"),
                "{text}"
            );
            assert!(text.contains("you may ask again"), "{text}");
        }
    }
}

#[test]
fn a_change_reads_the_same_whatever_its_stored_arguments() {
    let outcome = Outcome::ApplyFileDiffs(api::ApplyFileDiffsResult {
        result: Some(api::apply_file_diffs_result::Result::Error(
            api::apply_file_diffs_result::Error {
                message: "/repo/a.rs does not exist. Is the path correct?".to_owned(),
            },
        )),
    });

    for name in ["edit_files", "create_file"] {
        let good = result_text(
            &call(name, r#"{"file_path": "/repo/a.rs"}"#),
            Some(&outcome),
        );
        let broken = result_text(&call(name, r#"{"diffs": "#), Some(&outcome));
        assert_eq!(good, broken, "{name}");
        assert!(
            good.starts_with("Error: /repo/a.rs does not exist."),
            "{good}"
        );
    }
}

#[test]
fn a_change_without_a_result_may_have_been_saved() {
    for name in ["edit_files", "create_file"] {
        for missing in [None, Some(&Outcome::Cancel(()))] {
            let text = result_text(&call(name, r#"{"diffs": "#), missing);
            assert_ne!(text, CANCELLED, "{name}");
            assert!(
                text.contains("may also have been accepted and saved"),
                "{text}"
            );
        }
    }
}

#[test]
fn a_tool_the_client_did_not_declare_is_refused_like_an_unknown_one() {
    let calls = [
        call("read_files", r#"{"files": [{"path": "/a"}]}"#),
        call("grep", "{}"),
    ];

    let errors = check(
        &[&GREP],
        &calls,
        Some(FinishReason::ToolCalls),
        ZSH,
        &FakeSplitter,
    )
    .unwrap_err()
    .texts;

    assert_eq!(
        errors,
        [
            "Error: there is no tool named `read_files`. The call was not run. The tools you can \
             call are: grep."
                .to_owned(),
            NOT_RUN_WITH_THE_BATCH.to_owned(),
        ]
    );
}

#[test]
fn empty_arguments_are_kept_as_an_empty_object() {
    let streamed = |arguments: &str| StreamedCall {
        index: None,
        id: String::new(),
        name: "grep".to_owned(),
        arguments: arguments.to_owned(),
    };
    let ids = CountingIds::default();

    let calls = model_calls(
        vec![streamed(""), streamed(" \n"), streamed(r#"{"q": 1}"#)],
        &mut HashSet::new(),
        &ids,
    );

    let arguments: Vec<_> = calls.iter().map(|call| call.arguments.as_str()).collect();
    assert_eq!(arguments, ["{}", "{}", r#"{"q": 1}"#]);
}

#[test]
fn an_id_that_is_empty_or_already_given_to_a_call_is_replaced() {
    let streamed = |id: &str| StreamedCall {
        index: None,
        id: id.to_owned(),
        name: "grep".to_owned(),
        arguments: "{}".to_owned(),
    };
    let ids = CountingIds::default();
    let mut taken = HashSet::from(["call_0".to_owned()]);

    let calls = model_calls(
        vec![
            streamed("call_0"),
            streamed("call_1"),
            streamed("call_1"),
            streamed(""),
            streamed("call_2"),
        ],
        &mut taken,
        &ids,
    );

    let given: Vec<_> = calls.iter().map(|call| call.id.as_str()).collect();
    assert_eq!(given, ["id-1", "call_1", "id-2", "id-3", "call_2"]);
    let mut taken: Vec<_> = taken.into_iter().collect();
    taken.sort();
    assert_eq!(
        taken,
        ["call_0", "call_1", "call_2", "id-1", "id-2", "id-3"]
    );
}

#[test]
fn a_replacement_id_skips_the_ids_the_model_already_gave_its_calls() {
    let streamed = |id: &str| StreamedCall {
        index: None,
        id: id.to_owned(),
        name: "grep".to_owned(),
        arguments: "{}".to_owned(),
    };
    let ids = CountingIds::default();
    let mut taken = HashSet::from(["id-2".to_owned()]);

    let calls = model_calls(
        vec![streamed("id-1"), streamed(""), streamed("id-1")],
        &mut taken,
        &ids,
    );

    let given: Vec<_> = calls.iter().map(|call| call.id.as_str()).collect();
    assert_eq!(given, ["id-1", "id-3", "id-4"]);
}

#[test]
fn an_unknown_argument_is_refused_naming_every_argument_the_tool_takes() {
    let arguments = json!({ "depth": 2, "path": "." });
    let arguments = arguments.as_object().unwrap();
    let refusal = |members: &[&str]| only_arguments(arguments, members).unwrap_err();

    assert_eq!(
        refusal(&["path"]),
        "`depth` is not an argument of this tool, which takes only `path`"
    );
    assert_eq!(
        refusal(&["path", "queries"]),
        "`depth` is not an argument of this tool, which takes only `path` and `queries`"
    );
    assert_eq!(
        refusal(&["path", "queries", "patterns"]),
        "`depth` is not an argument of this tool, which takes only `path`, `queries` and \
         `patterns`"
    );
    assert_eq!(
        refusal(&[]),
        "`depth` is not an argument of this tool, which takes no arguments"
    );
    assert_eq!(only_arguments(arguments, &["path", "depth"]), Ok(()));
}

#[test]
fn calls_that_all_parse_become_their_actions_in_order() {
    let calls = [
        call("grep", r#"{"q": "first"}"#),
        call("grep", r#"{"q": "second"}"#),
    ];

    let actions = check(&[&GREP], &calls, None, ZSH, &FakeSplitter).unwrap();

    let queries: Vec<_> = actions
        .iter()
        .map(|action| match action {
            Action::Grep(grep) => grep.queries[0].as_str(),
            other => panic!("expected a Grep action, got {other:?}"),
        })
        .collect();
    assert_eq!(queries, [r#""first""#, r#""second""#]);
}

#[test]
fn a_result_reads_according_to_the_stored_arguments_of_its_call_even_broken_ones() {
    let outcome = Outcome::FileGlobV2(api::FileGlobV2Result {
        result: Some(api::file_glob_v2_result::Result::Success(
            api::file_glob_v2_result::Success {
                matched_files: vec![api::file_glob_v2_result::success::FileGlobMatch {
                    file_path: "/repo/a.rs".to_owned(),
                }],
                warnings: String::new(),
            },
        )),
    });
    let text = |arguments: &str| result_text(&call("file_glob", arguments), Some(&outcome));

    assert_eq!(text(r#"{"patterns": ["*.rs"]}"#), "/repo/a.rs");
    for several_or_unknown in [
        r#"{"patterns": ["*.rs", "*.md"]}"#,
        r#"{"patterns": "#,
        "[]",
    ] {
        assert!(
            text(several_or_unknown).ends_with(
                "may also hold directories whose names match the \
                                                 second or a later pattern."
            ),
            "{several_or_unknown}"
        );
    }
}

#[test]
fn a_read_of_a_command_without_a_result_says_the_command_may_still_be_running() {
    let read = call("read_command_output", r#"{"command_id": "blk-4"}"#);

    for missing in [None, Some(&Outcome::Cancel(()))] {
        let text = result_text(&read, missing);
        assert!(
            text.starts_with("The read of command `blk-4` was cancelled before it returned"),
            "{text}"
        );
        assert!(text.contains("may still be running"), "{text}");
    }
    let broken = call("read_command_output", r#"{"command_id": "#);
    assert!(result_text(&broken, None).starts_with("The read was cancelled"));
}

#[test]
fn a_command_without_a_result_does_not_read_as_surely_not_run() {
    let run = call("run_shell_command", r#"{"command": "ls"}"#);

    for text in [
        result_text(&run, None),
        result_text(&run, Some(&Outcome::Cancel(()))),
    ] {
        assert_ne!(text, CANCELLED);
        assert!(text.contains("did not run"), "{text}");
        assert!(text.contains("may also have started"), "{text}");
    }
}

#[test]
fn the_model_reads_cancelled_for_a_missing_or_cancel_result_and_a_hooks_reason() {
    let read = call("read_files", r#"{"files": ["/a"]}"#);
    assert_eq!(result_text(&read, None), CANCELLED);
    assert_eq!(result_text(&read, Some(&Outcome::Cancel(()))), CANCELLED);
    assert_eq!(
        result_text(
            &read,
            Some(&Outcome::DeniedByHook(api::DeniedByHook {
                reason: "Reading secrets is not allowed.".to_owned(),
            }))
        ),
        "A hook denied the call before it ran. The reason it gave: Reading secrets is not \
         allowed."
    );
}
