//! A command the main model runs interactively: its subtask opens straight into the subagent.

use super::*;

const TASK: &str = "Print 2 + 2, then leave the interpreter.";

const INTERACTIVE_ARGS: &str = r#"{"command": "python3", "interactive": true, "task": "Print 2 + 2, then leave the interpreter.", "expected_duration_seconds": 60}"#;

const PROMPT: &str = ">>> <|cursor|>";

/// A `RunShellCommand` result as the client sends it for `python3` still running and showing
/// `output`.
#[allow(deprecated)]
fn python_snapshot(tool_call_id: &str, output: &str) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::RunShellCommand(api::RunShellCommandResult {
            command: "python3".to_owned(),
            result: Some(
                api::run_shell_command_result::Result::LongRunningCommandSnapshot(snapshot(output)),
            ),
            output: String::new(),
            exit_code: 0,
        }),
    )
}

/// The subagent's first round: it answers the prompt with a line.
fn first_write() -> Canned {
    calling_after(
        "The interpreter is ready.",
        &[("w1", "write_line", r#"{"text": "print(2 + 2)"}"#)],
        "tool_calls",
    )
}

/// The Subagent call in the root.
fn subagent_call_message(store: &Store) -> &api::Message {
    store
        .root()
        .messages
        .iter()
        .find(|message| {
            matches!(
                &message.message,
                Some(Kind::ToolCall(api::message::ToolCall {
                    tool: Some(Tool::Subagent(_)),
                    ..
                }))
            )
        })
        .expect("the root holds the Subagent call")
}

#[test]
fn an_interactive_command_s_first_snapshot_opens_its_subtask_straight_into_the_subagent() {
    let harness = Harness::new(vec![running(INTERACTIVE_ARGS), first_write()]);
    let (mut store, run_id) = command_started(&harness);
    let now_ms = server_data::to_millis(harness.clock.now());

    let events = send(&harness, &mut store, vec![python_snapshot(&run_id, PROMPT)]);

    assert_eq!(model_calls_made(&harness), 2);
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("root: result {run_id}"),
            "root: subagent call".to_owned(),
            "create subtask under root".to_owned(),
            "subtask: output".to_owned(),
            "subtask: model call".to_owned(),
        ],
        "no read goes out before the subagent's call"
    );
    let call = subagent_call_message(&store);
    assert_eq!(
        ServerData::read(&call.server_message_data).cli,
        Some(server_data::Cli {
            for_call: run_id,
            mode: server_data::CliMode::Interact,
            command: "python3".to_owned(),
            task: TASK.to_owned(),
            expected_seconds: Some(60),
            started_ms: now_ms - 2_000,
            deadline_ms: now_ms,
        })
    );
    assert_eq!(
        chat_messages_sent(&harness, 1),
        [
            json!({ "role": "system", "content": subagent_prompt() }),
            json!({
                "role": "user",
                "content": "Task: Print 2 + 2, then leave the interpreter.\n\nCommand:\npython3\n\n\
                            Expected to take: 1 min\n\nThe command is still running.\n\
                            Running for: 2 s\nExpected to take: 1 min\n\
                            Output so far, with `<|cursor|>` where the cursor is:\n>>> <|cursor|>"
            }),
        ]
    );
    assert_eq!(
        tool_names(&harness, 1),
        [
            "write_line",
            "write_text",
            "press_keys",
            "read_output",
            "hand_over_to_user",
            "finish"
        ]
    );
    let (_, write) = subagent_call(&events, &store);
    assert_eq!(write, line_written("print(2 + 2)"));
    assert!(
        added_messages(&events)
            .iter()
            .all(|message| message.request_id == init(&events).request_id)
    );
    assert!(is_done(&events));
    assert_eq!(carried(&store), ["root", "subtask"]);
}

/// The subagent's writes reach the command; once a write's result says the command ended, the main
/// model hears of it as one call with one result, with the input sent. Each agent's input rebuilt
/// from a restored conversation is the one it was sent.
#[test]
fn an_interactive_command_that_ends_reaches_the_main_model_as_one_call_with_the_input_sent() {
    let canned = || {
        vec![
            running(INTERACTIVE_ARGS),
            first_write(),
            calling_after(
                "It printed 4.",
                &[("w2", "write_line", r#"{"text": "exit()"}"#)],
                "tool_calls",
            ),
            answer(&["Python printed 4."]),
            answer(&["You are welcome."]),
        ]
    };
    let harness = Harness::new(canned());
    let (mut store, run_id) = command_started(&harness);
    let events = send(&harness, &mut store, vec![python_snapshot(&run_id, PROMPT)]);
    let (first_id, _) = subagent_call(&events, &store);
    harness.clock.advance(secs(1));
    let printed = vec![write_snapshot(
        &first_id,
        ">>> print(2 + 2)\n4\n>>> <|cursor|>",
    )];
    let before_the_write = store.restored();

    let events = send(&harness, &mut store, printed.clone());
    let (second_id, second) = subagent_call(&events, &store);
    harness.clock.advance(secs(1));
    let closing = send(
        &harness,
        &mut store,
        vec![write_finished(&second_id, ">>> exit()\n", 0)],
    );
    let before_thanks = store.restored();
    store.apply(&harness.run(with_commands(store.request(query_input("thanks", None)))));
    let subagent_restored = Harness::new(canned()[2..3].to_vec());
    subagent_restored.clock.advance(secs(1));
    subagent_restored.run(with_commands(
        before_the_write.request(inputs(printed, None)),
    ));
    let main_restored = Harness::new(canned()[4..].to_vec());
    main_restored.run(with_commands(
        before_thanks.request(query_input("thanks", None)),
    ));

    assert_eq!(second, line_written("exit()"));
    assert_eq!(model_calls_made(&harness), 5);
    let subagent_first = chat_messages_sent(&harness, 1);
    let subagent_second = chat_messages_sent(&harness, 2);
    assert_extends(&subagent_first, &subagent_second);
    assert_eq!(
        chat_messages_sent(&subagent_restored, 0),
        subagent_second,
        "the subagent's input rebuilt from a restored conversation"
    );
    assert_eq!(
        writes(&closing, &store.root().id),
        [
            format!("subtask: result {second_id}"),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ],
        "the subagent is not called once the command ended"
    );
    let payload = closing_payload(&closing);
    assert_eq!(payload["outcome"], "ended");
    assert_eq!(payload["summary"], "It printed 4.");
    let result = "Exit code: 0\nOutput:\n>>> exit()\n\n\
                  Input sent to the command while it ran, in order:\n\
                  - write_line \"print(2 + 2)\"\n- write_line \"exit()\"";
    assert_eq!(payload["result"], result);
    let main = chat_messages_sent(&harness, 3);
    assert_extends(&chat_messages_sent(&harness, 0), &main);
    let calls: Vec<_> = main
        .iter()
        .filter_map(|message| message.get("tool_calls"))
        .flat_map(|calls| calls.as_array().unwrap())
        .map(|call| call["function"]["arguments"].as_str().unwrap())
        .collect();
    assert_eq!(calls, [INTERACTIVE_ARGS]);
    assert_eq!(
        tool_messages(&main),
        [&json!({
            "role": "tool",
            "tool_call_id": "call_c",
            "content": format!("{result}\n\nIt printed 4.")
        })]
    );
    let last = chat_messages_sent(&harness, 4);
    assert_extends(&main, &last);
    assert_eq!(
        chat_messages_sent(&main_restored, 0),
        last,
        "the main model's input rebuilt from a restored conversation"
    );
    assert_eq!(carried(&store), ["root"]);
}

#[test]
fn finish_leaves_an_interactive_command_running_with_the_subagent_s_summary() {
    const SUMMARY: &str = "Printed 4; the interpreter is open for the user.";
    let harness = Harness::new(vec![
        running(INTERACTIVE_ARGS),
        first_write(),
        calling_after(
            "It printed 4.",
            &[("f1", "finish", &json!({ "summary": SUMMARY }).to_string())],
            "tool_calls",
        ),
        answer(&["Python printed 4; the interpreter is still open."]),
    ]);
    let (mut store, run_id) = command_started(&harness);
    let events = send(&harness, &mut store, vec![python_snapshot(&run_id, PROMPT)]);
    let (write_id, _) = subagent_call(&events, &store);

    let events = send(
        &harness,
        &mut store,
        vec![write_snapshot(
            &write_id,
            ">>> print(2 + 2)\n4\n>>> <|cursor|>",
        )],
    );

    assert_eq!(model_calls_made(&harness), 4);
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {write_id}"),
            "subtask: output".to_owned(),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ]
    );
    let payload = closing_payload(&events);
    assert_eq!(payload["outcome"], "left_running");
    assert_eq!(payload["summary"], SUMMARY);
    let result = payload["result"].as_str().unwrap();
    assert!(
        result.contains("\nCommand id: blk-1\nOutput so far:\n>>> print(2 + 2)\n4\n>>>\n")
            && result.ends_with(
                "\n\nInput sent to the command while it ran, in order:\n\
                 - write_line \"print(2 + 2)\""
            ),
        "{result}"
    );
    assert_eq!(only_tool_text(&harness), format!("{result}\n\n{SUMMARY}"));
    assert_eq!(carried(&store), ["root"]);
}

/// A client that offers the CLI agent no way to read the command gets no subtask: the snapshot
/// goes to the main model.
#[test]
fn without_a_read_for_the_cli_agent_an_interactive_command_s_snapshot_goes_to_the_main_model() {
    let harness = Harness::new(vec![
        running(INTERACTIVE_ARGS),
        answer(&["It waits at the prompt."]),
    ]);
    let without_cli_read = |request| {
        declaring_for_cli_agent(
            with_commands(request),
            &[api::ToolType::WriteToLongRunningShellCommand],
        )
    };
    let first = harness.run(without_cli_read(first_request("run python")));
    let run_id = added_calls(&first)[0].0.tool_call_id.clone();
    let mut store = Store::default();
    store.apply(&first);

    let events = harness.run(without_cli_read(
        store.request(inputs(vec![python_snapshot(&run_id, PROMPT)], None)),
    ));
    store.apply(&events);

    assert_eq!(model_calls_made(&harness), 2);
    assert!(!shape(&events).contains(&"create_task"));
    assert!(added_calls(&events).is_empty());
    assert_eq!(
        chat_messages_sent(&harness, 1)[0]["content"],
        prompt::system_prompt(&PromptValues {
            product_name: PRODUCT,
            model_name: MODEL,
        })
    );
    assert!(
        only_tool_text(&harness).starts_with(
            "The command was still running when this result was taken.\nCommand id: blk-1\n\
             Output so far:\n>>>\n\n"
        ),
        "{}",
        only_tool_text(&harness)
    );
    assert_eq!(carried(&store), ["root"]);
}

#[test]
fn an_interactive_command_that_ends_before_its_first_snapshot_returns_as_any_command() {
    let harness = Harness::new(vec![running(INTERACTIVE_ARGS), answer(&["It printed 4."])]);
    let (mut store, run_id) = command_started(&harness);

    let events = send(
        &harness,
        &mut store,
        vec![command_finished(&run_id, "python3", "4\n")],
    );

    assert_eq!(model_calls_made(&harness), 2);
    assert!(!shape(&events).contains(&"create_task"));
    assert_eq!(only_tool_text(&harness), "Exit code: 0\nOutput:\n4");
    assert_eq!(carried(&store), ["root"]);
}
