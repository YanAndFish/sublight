//! The subagent that looks after a command under a CLI subtask once the harness stops waiting.

use api::message::tool_call::Tool;
use api::message::tool_call::write_to_long_running_shell_command::mode::Mode as WriteMode;
use api::request::input::tool_call_result::Result as Sent;

use super::*;

const LISTENING: &str = "listening on 3000\n<|cursor|>";

/// A conversation whose command came back still running from a read that ended at the command's
/// deadline, the stream that request answered with, and the canned responses `later` for what
/// follows.
fn past_its_time(later: Vec<Canned>) -> (Harness, Store, Vec<api::ResponseEvent>) {
    let mut canned = vec![running(RUN_ARGS)];
    canned.extend(later);
    let harness = Harness::new(canned);
    let (mut store, run_id) = command_started(&harness);
    let hop = send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );
    let (read, _, _) = wait_read(&hop);
    harness.clock.advance(secs(300));
    let events = send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );
    (harness, store, events)
}

fn snapshot(output: &str) -> api::LongRunningShellCommandSnapshot {
    api::LongRunningShellCommandSnapshot {
        output: output.to_owned(),
        cursor: "<|cursor|>".to_owned(),
        command_id: "blk-1".to_owned(),
        ..Default::default()
    }
}

fn ended(output: &str, exit_code: i32) -> api::ShellCommandFinished {
    api::ShellCommandFinished {
        output: output.to_owned(),
        exit_code,
        command_id: "blk-1".to_owned(),
        start_ts: None,
        finish_ts: None,
    }
}

fn result_of(tool_call_id: &str, result: Sent) -> UserInputKind {
    UserInputKind::ToolCallResult(api::request::input::ToolCallResult {
        tool_call_id: tool_call_id.to_owned(),
        result: Some(result),
    })
}

/// A write's result as the client sends it a moment after the write, the command still running.
fn write_snapshot(tool_call_id: &str, output: &str) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
            result: Some(
                api::write_to_long_running_shell_command_result::Result::LongRunningCommandSnapshot(
                    snapshot(output),
                ),
            ),
        }),
    )
}

fn write_finished(tool_call_id: &str, output: &str, exit_code: i32) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
            result: Some(
                api::write_to_long_running_shell_command_result::Result::CommandFinished(ended(
                    output, exit_code,
                )),
            ),
        }),
    )
}

/// A hand-over's result as the client sends it once the user gave the command back.
fn handed_back(tool_call_id: &str, output: &str) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::TransferShellCommandControlToUser(api::TransferShellCommandControlToUserResult {
            result: Some(
                api::transfer_shell_command_control_to_user_result::Result::LongRunningCommandSnapshot(
                    snapshot(output),
                ),
            ),
        }),
    )
}

fn hand_over_finished(tool_call_id: &str, output: &str) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::TransferShellCommandControlToUser(api::TransferShellCommandControlToUserResult {
            result: Some(
                api::transfer_shell_command_control_to_user_result::Result::CommandFinished(ended(
                    output, 0,
                )),
            ),
        }),
    )
}

/// The text of each answer message in `task`, in order.
fn texts(task: &api::Task) -> Vec<String> {
    task.messages
        .iter()
        .filter_map(|message| match &message.message {
            Some(Kind::AgentOutput(output)) => Some(output.text.clone()),
            _ => None,
        })
        .collect()
}

/// The calls a stream adds to the subtask, each with its protocol id.
fn subtask_calls(events: &[api::ResponseEvent], store: &Store) -> Vec<(String, Tool)> {
    let subtask_id = &store.subtask().id;
    actions(events)
        .into_iter()
        .filter_map(|action| match action {
            Action::AddMessagesToTask(add) if add.task_id == *subtask_id => Some(&add.messages),
            _ => None,
        })
        .flatten()
        .filter_map(|message| match &message.message {
            Some(Kind::ToolCall(api::message::ToolCall {
                tool_call_id,
                tool: Some(tool),
            })) => Some((tool_call_id.clone(), tool.clone())),
            _ => None,
        })
        .collect()
}

/// The one call of the subagent a stream adds to the subtask: its protocol id and what it does.
fn subagent_call(events: &[api::ResponseEvent], store: &Store) -> (String, Tool) {
    let calls = subtask_calls(events, store);
    let [call] = calls.as_slice() else {
        panic!("expected one call in the subtask, got {calls:?}");
    };
    call.clone()
}

/// The write of `line` followed by Enter, as `write_line` sends it.
fn line_written(line: &str) -> Tool {
    Tool::WriteToLongRunningShellCommand(api::message::tool_call::WriteToLongRunningShellCommand {
        input: format!("{line}\r").into_bytes(),
        mode: Some(
            api::message::tool_call::write_to_long_running_shell_command::Mode {
                mode: Some(WriteMode::Raw(())),
            },
        ),
        command_id: "blk-1".to_owned(),
    })
}

fn tool_names(harness: &Harness, index: usize) -> Vec<String> {
    harness.transport.bodies()[index]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

fn subagent_prompt() -> String {
    prompt::cli_subagent_prompt(&PromptValues {
        product_name: PRODUCT,
        model_name: MODEL,
    })
}

const FIRST_STATE: &str = "Task: Wait for this command to end.\n\nCommand:\nnpm run dev\n\n\
                           Expected to take: 5 min\n\nThe command is still running.\n\
                           Running for: 5 min 2 s\nExpected to take: 5 min\n\
                           Output unchanged for at least: 5 min\n\
                           Output so far, with `<|cursor|>` where the cursor is:\n\
                           listening on 3000\n<|cursor|>";

#[test]
fn past_its_time_the_command_goes_to_the_subagent_with_its_task_and_its_state() {
    let (harness, store, events) = past_its_time(vec![calling_after(
        "It waits for input.",
        &[("w1", "write_line", r#"{"text": "y"}"#)],
        "tool_calls",
    )]);

    assert_eq!(model_calls_made(&harness), 2);
    let sent = chat_messages_sent(&harness, 1);
    assert_eq!(
        sent,
        [
            json!({ "role": "system", "content": subagent_prompt() }),
            json!({ "role": "user", "content": FIRST_STATE }),
        ]
    );
    assert_eq!(
        tool_names(&harness, 1),
        [
            "write_line",
            "write_text",
            "press_keys",
            "read_output",
            "hand_over_to_user"
        ]
    );
    let read = store.subtask().messages[0].clone();
    let Some(Kind::ToolCall(read)) = read.message else {
        panic!("the subtask opens with the harness's read");
    };
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {}", read.tool_call_id),
            "subtask: output".to_owned(),
            "subtask: model call".to_owned(),
        ]
    );
    let (_, write) = subagent_call(&events, &store);
    assert_eq!(write, line_written("y"));
    assert_eq!(texts(store.subtask()), ["It waits for input."]);
    assert!(is_done(&events));
    assert_eq!(finished(&events).token_usage.len(), 1);
    assert_eq!(carried(&store), ["root", "subtask"]);
}

#[test]
fn the_write_s_result_goes_back_to_the_subagent_whose_input_grows_and_survives_a_restore() {
    let later = || {
        vec![
            calling_after(
                "It asks to confirm.",
                &[("w1", "write_line", r#"{"text": "y"}"#)],
                "tool_calls",
            ),
            calling_after(
                "Confirmed.",
                &[("r1", "read_output", r#"{"wait_seconds": 5}"#)],
                "tool_calls",
            ),
        ]
    };
    let (harness, mut store, events) = past_its_time(later());
    let (write_id, _) = subagent_call(&events, &store);
    harness.clock.advance(secs(1));

    let restored = store.restored();
    let input = vec![write_snapshot(
        &write_id,
        "Proceed? y\nlistening on 3000\n<|cursor|>",
    )];
    let events = send(&harness, &mut store, input.clone());
    let after_restore = Harness::new(later()[1..].to_vec());
    after_restore.clock.advance(
        harness
            .clock
            .now()
            .duration_since(after_restore.clock.now())
            .unwrap(),
    );
    after_restore.run(with_commands(restored.request(inputs(input, None))));

    assert_eq!(model_calls_made(&harness), 3);
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {write_id}"),
            "subtask: output".to_owned(),
            "subtask: read".to_owned(),
        ]
    );
    let (_, read) = subagent_call(&events, &store);
    assert_eq!(
        read,
        Tool::ReadShellCommandOutput(api::message::tool_call::ReadShellCommandOutput {
            command_id: "blk-1".to_owned(),
            delay: Some(Delay::Duration(prost_types::Duration {
                seconds: 5,
                nanos: 0
            })),
        })
    );
    let first = chat_messages_sent(&harness, 1);
    let second = chat_messages_sent(&harness, 2);
    assert_extends(&first, &second);
    assert_eq!(
        second[2..],
        [
            json!({
                "role": "assistant",
                "content": "It asks to confirm.",
                "tool_calls": [{
                    "id": "w1",
                    "type": "function",
                    "function": { "name": "write_line", "arguments": r#"{"text": "y"}"# }
                }]
            }),
            json!({
                "role": "tool",
                "tool_call_id": "w1",
                "content": "The command is still running.\nRunning for: 5 min 3 s\n\
                            Expected to take: 5 min\n\
                            Output so far, with `<|cursor|>` where the cursor is:\n\
                            Proceed? y\nlistening on 3000\n<|cursor|>"
            }),
        ]
    );
    assert_eq!(
        chat_messages_sent(&after_restore, 0),
        second,
        "a restored conversation rebuilds the same input"
    );
}

/// The subagent stops by saying so, without a call. The command it was to wait for stays watched:
/// the stream ends with a read of the harness that waits for the command to end, and one that comes
/// back still running is followed by the next, without a model call. The read that sees the command
/// end closes the subtask, with the subagent's last text as the summary, and the main model answers
/// in the same stream.
#[test]
fn text_alone_in_a_wait_is_followed_by_reads_until_the_command_s_end_closes_the_subtask() {
    let later = || {
        vec![
            calling_after(
                "It asks to confirm.",
                &[("w1", "write_line", r#"{"text": "y"}"#)],
                "tool_calls",
            ),
            answer(&["The server is up on port 3000."]),
            answer(&["The server stopped."]),
            answer(&["You are welcome."]),
        ]
    };
    let (harness, mut store, events) = past_its_time(later());
    let (write_id, _) = subagent_call(&events, &store);

    let stopped = send(
        &harness,
        &mut store,
        vec![write_snapshot(&write_id, LISTENING)],
    );
    let (first, _, first_delay) = wait_read(&stopped);
    harness.clock.advance(secs(120));
    let again = send(
        &harness,
        &mut store,
        vec![read_snapshot(&first, "blk-1", LISTENING)],
    );
    let (second, _, second_delay) = wait_read(&again);
    let calls_while_reading = model_calls_made(&harness);
    let open = carried(&store);
    harness.clock.advance(secs(90));
    let events = send(
        &harness,
        &mut store,
        vec![read_finished(&second, "blk-1", "bye\n", 0)],
    );
    let restored = store.restored();
    store.apply(&harness.run(with_commands(store.request(query_input("thanks", None)))));
    let after_restore = Harness::new(later()[3..].to_vec());
    after_restore.run(with_commands(restored.request(query_input("thanks", None))));

    assert_eq!(
        writes(&stopped, &store.root().id),
        [
            format!("subtask: result {write_id}"),
            "subtask: output".to_owned(),
            "subtask: read".to_owned(),
        ],
        "no Subagent result, and a read after the answer"
    );
    assert_eq!(transaction_actions(&stopped), ["begin", "commit"]);
    assert!(is_done(&stopped));
    assert_eq!(
        writes(&again, &store.root().id),
        [
            format!("subtask: result {first}"),
            "subtask: read".to_owned()
        ]
    );
    assert!(is_done(&again));
    assert_eq!(
        [first_delay, second_delay],
        [Delay::OnCompletion(()), Delay::OnCompletion(())],
        "each read waits for the command to end"
    );
    assert_eq!(calls_while_reading, 3, "the reads call no model");
    assert_eq!(open, ["root", "subtask"]);
    assert_eq!(
        model_calls_made(&harness),
        5,
        "the main model, the subagent twice, then the main model twice"
    );
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {second}"),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ],
        "the subagent is not called once the command ended"
    );
    assert_eq!(transaction_actions(&events), ["begin", "commit"]);
    assert_eq!(
        texts(store.subtask()),
        ["It asks to confirm.", "The server is up on port 3000."]
    );
    assert_eq!(
        texts(store.root()),
        ["Let me look.", "The server stopped.", "You are welcome."]
    );
    let payload = closing_payload(&events);
    assert_eq!(payload["outcome"], "ended");
    assert_eq!(payload["summary"], "The server is up on port 3000.");
    let result = "Exit code: 0\nOutput:\nbye\n\n\
                  Input sent to the command while it ran, in order:\n- write_line \"y\"";
    assert_eq!(payload["result"], result);
    assert!(is_done(&events));
    assert_eq!(carried(&store), ["root"]);
    let main = chat_messages_sent(&harness, 3);
    assert_eq!(
        main[0]["content"],
        prompt::system_prompt(&PromptValues {
            product_name: PRODUCT,
            model_name: MODEL,
        })
    );
    assert_extends(&chat_messages_sent(&harness, 0), &main);
    let calls: Vec<_> = main
        .iter()
        .filter_map(|message| message.get("tool_calls"))
        .flat_map(|calls| calls.as_array().unwrap())
        .map(|call| call["id"].as_str().unwrap())
        .collect();
    assert_eq!(calls, ["call_c"], "one call");
    assert_eq!(
        tool_messages(&main),
        [&json!({
            "role": "tool",
            "tool_call_id": "call_c",
            "content": format!("{result}\n\nThe server is up on port 3000.")
        })],
        "and one result"
    );
    assert!(
        !main
            .iter()
            .any(|message| message.to_string().contains("It asks to confirm")),
        "the subagent's own conversation stays out of the main model's"
    );
    let last = chat_messages_sent(&harness, 4);
    assert_extends(&main, &last);
    assert_eq!(
        chat_messages_sent(&after_restore, 0),
        last,
        "a restored conversation rebuilds the same input"
    );
}

/// A read after the subagent stopped that comes back still running long before its time, for no
/// reason the client gives, stops the reading, and the subtask stays open.
#[test]
fn a_read_after_the_subagent_stopped_that_comes_back_early_stops_the_reading() {
    let (harness, mut store, events) = past_its_time(vec![answer(&[
        "It is listening on 3000 and needs nothing.",
    ])]);
    let (read, _, _) = wait_read(&events);
    harness.clock.advance(secs(10));
    store.may_stop_watching = true;

    let early = send(
        &harness,
        &mut store,
        vec![read_output_snapshot(&read, snapshot(LISTENING))],
    );

    assert_eq!(
        writes(&early, &store.root().id),
        [format!("subtask: result {read}")],
        "no read follows, and nothing closes the subtask"
    );
    assert!(is_done(&early));
    assert_eq!(model_calls_made(&harness), 2);
    assert_eq!(carried(&store), ["root", "subtask"]);
}

#[test]
fn a_write_whose_result_says_the_command_ended_closes_the_subtask_without_the_subagent() {
    let (harness, mut store, events) = past_its_time(vec![
        calling_after(
            "Stopping the server.",
            &[("k1", "press_keys", r#"{"keys": ["ctrl-c"]}"#)],
            "tool_calls",
        ),
        answer(&["The server stopped."]),
    ]);
    let (keys_id, keys) = subagent_call(&events, &store);
    assert_eq!(
        keys,
        Tool::WriteToLongRunningShellCommand(
            api::message::tool_call::WriteToLongRunningShellCommand {
                input: vec![0x03],
                mode: Some(
                    api::message::tool_call::write_to_long_running_shell_command::Mode {
                        mode: Some(WriteMode::Raw(())),
                    },
                ),
                command_id: "blk-1".to_owned(),
            }
        )
    );

    let events = send(
        &harness,
        &mut store,
        vec![write_finished(&keys_id, "^C\n", 130)],
    );

    assert_eq!(
        model_calls_made(&harness),
        3,
        "the subagent is not called again"
    );
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {keys_id}"),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ]
    );
    let payload = closing_payload(&events);
    assert_eq!(payload["outcome"], "ended");
    assert_eq!(payload["summary"], "Stopping the server.");
    assert!(
        payload["result"].as_str().unwrap().ends_with(
            "\n\nInput sent to the command while it ran, in order:\n- press_keys [\"ctrl-c\"]"
        ),
        "{}",
        payload["result"]
    );
    let main = chat_messages_sent(&harness, 2);
    assert_eq!(tool_messages(&main).len(), 1);
    assert_eq!(carried(&store), ["root"]);
}

#[test]
fn a_write_whose_result_is_an_error_closes_the_subtask_as_gone() {
    let (harness, mut store, events) = past_its_time(vec![
        calling_after(
            "Answering the prompt.",
            &[("w1", "write_line", r#"{"text": "y"}"#)],
            "tool_calls",
        ),
        answer(&["The command is gone."]),
    ]);
    let (write_id, _) = subagent_call(&events, &store);

    let events = send(
        &harness,
        &mut store,
        vec![result_of(
            &write_id,
            Sent::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
                result: Some(
                    api::write_to_long_running_shell_command_result::Result::Error(
                        api::ShellCommandError {
                            r#type: Some(api::shell_command_error::Type::CommandNotFound(())),
                        },
                    ),
                ),
            }),
        )],
    );

    assert_eq!(
        model_calls_made(&harness),
        3,
        "the subagent is not called again"
    );
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {write_id}"),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ]
    );
    let payload = closing_payload(&events);
    assert_eq!(payload["outcome"], "gone");
    let gone = "Error: the command started, and then the terminal no longer had a command with the \
                id `blk-1`. Whether and how it ended is unknown. Do not read this id again.";
    assert_eq!(
        payload["result"], gone,
        "a write that never reached the command is not listed as input"
    );
    assert_eq!(
        only_tool_text(&harness),
        format!("{gone}\n\nAnswering the prompt.")
    );
    assert_eq!(carried(&store), ["root"]);
}

/// A result of a read of the subagent: the command still running, showing `output`.
fn read_output_snapshot(
    tool_call_id: &str,
    snapshot: api::LongRunningShellCommandSnapshot,
) -> UserInputKind {
    result_of(
        tool_call_id,
        Sent::ReadShellCommandOutput(api::ReadShellCommandOutputResult {
            command: "npm run dev".to_owned(),
            result: Some(
                api::read_shell_command_output_result::Result::LongRunningCommandSnapshot(snapshot),
            ),
        }),
    )
}

/// The output stayed the same at least since the earliest snapshot of the unbroken run of equal
/// ones that ends at each snapshot; a snapshot whose output differs from the one before tells
/// nothing of how long it stayed. The process activity a snapshot carries follows the timers.
#[test]
fn the_unchanged_time_counts_the_run_of_equal_snapshots_and_activity_follows_the_timers() {
    let later = || {
        vec![
            calling_after(
                "Looking again.",
                &[("r1", "read_output", r#"{"wait_seconds": 10}"#)],
                "tool_calls",
            ),
            calling(
                &[("r2", "read_output", r#"{"wait_seconds": 5}"#)],
                "tool_calls",
            ),
            calling(
                &[("r3", "read_output", r#"{"wait_seconds": 7}"#)],
                "tool_calls",
            ),
            answer(&["It waits for an answer."]),
        ]
    };
    let (harness, mut store, events) = past_its_time(later());
    let (first_read, _) = subagent_call(&events, &store);
    let prompt = "Proceed? [y/N] <|cursor|>";

    harness.clock.advance(secs(10));
    let events = send(
        &harness,
        &mut store,
        vec![read_output_snapshot(&first_read, snapshot(LISTENING))],
    );
    let (second_read, _) = subagent_call(&events, &store);
    harness.clock.advance(secs(5));
    let sampled = api::LongRunningShellCommandSnapshot {
        activity: Some(api::LongRunningShellCommandActivity {
            since_last_activity: Some(prost_types::Duration {
                seconds: 3,
                nanos: 0,
            }),
            process: Some(api::long_running_shell_command_activity::ProcessActivity {
                cpu_time_delta_ms: 20,
                state: api::long_running_shell_command_activity::process_activity::State::Sleeping
                    as i32,
                live_process_count: 1,
                io_write_bytes_delta: 0,
            }),
        }),
        ..snapshot(prompt)
    };
    let events = send(
        &harness,
        &mut store,
        vec![read_output_snapshot(&second_read, sampled)],
    );
    let (third_read, _) = subagent_call(&events, &store);
    harness.clock.advance(secs(7));
    let restored = store.restored();
    let input = vec![read_output_snapshot(&third_read, snapshot(prompt))];
    send(&harness, &mut store, input.clone());
    let after_restore = Harness::new(later()[3..].to_vec());
    after_restore.clock.advance(
        harness
            .clock
            .now()
            .duration_since(after_restore.clock.now())
            .unwrap(),
    );
    after_restore.run(with_commands(restored.request(inputs(input, None))));

    assert_eq!(model_calls_made(&harness), 5);
    assert_eq!(
        chat_messages_sent(&harness, 1)[1]["content"],
        FIRST_STATE,
        "two equal snapshots: at least the time between them"
    );
    let inputs: Vec<_> = (1..5)
        .map(|index| chat_messages_sent(&harness, index))
        .collect();
    for pair in inputs.windows(2) {
        assert_extends(&pair[0], &pair[1]);
    }
    let last = &inputs[3];
    let texts: Vec<_> = tool_messages(last)
        .iter()
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        texts,
        [
            "The command is still running.\nRunning for: 5 min 12 s\nExpected to take: 5 min\n\
             Output unchanged for at least: 5 min 10 s\n\
             Output so far, with `<|cursor|>` where the cursor is:\nlistening on 3000\n<|cursor|>",
            "The command is still running.\nRunning for: 5 min 17 s\nExpected to take: 5 min\n\
             Processes last active: 3 s ago\nProcess state: sleeping, with 1 live process\n\
             Output so far, with `<|cursor|>` where the cursor is:\nProceed? [y/N] <|cursor|>",
            "The command is still running.\nRunning for: 5 min 24 s\nExpected to take: 5 min\n\
             Output unchanged for at least: 7 s\n\
             Output so far, with `<|cursor|>` where the cursor is:\nProceed? [y/N] <|cursor|>",
        ],
        "three equal snapshots, then a change, then the same output again"
    );
    assert_eq!(
        chat_messages_sent(&after_restore, 0),
        *last,
        "a restored conversation rebuilds the same input"
    );
}

#[test]
fn a_round_of_two_calls_is_withdrawn_and_the_subagent_asked_for_one() {
    let (harness, store, events) = past_its_time(vec![
        calling_after(
            "Both at once.",
            &[
                ("w1", "write_line", r#"{"text": "y"}"#),
                ("r1", "read_output", "{}"),
            ],
            "tool_calls",
        ),
        calling_after(
            "One at a time.",
            &[("w2", "write_line", r#"{"text": "y"}"#)],
            "tool_calls",
        ),
    ]);

    assert_eq!(model_calls_made(&harness), 3);
    assert_eq!(
        transaction_actions(&events),
        ["begin", "rollback", "begin", "commit"]
    );
    assert_eq!(texts(store.subtask()), ["One at a time."]);
    let (_, write) = subagent_call(&events, &store);
    assert_eq!(write, line_written("y"));
    let retried = chat_messages_sent(&harness, 2);
    let rejected: Vec<_> = tool_messages(&retried)
        .iter()
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect();
    let one_call = "Not run: this response held 2 tool calls, and a response may hold only one. \
                    None of them ran. Send one call per response: each call acts on the terminal \
                    and has to see what the one before it did.";
    assert_eq!(rejected, [one_call, one_call]);
    assert_eq!(retried[0]["content"], subagent_prompt());
}

/// A prompt to the subtask cancels the read that follows the subagent's stop and reads the command
/// at once. The snapshot goes to the subagent with the prompt, in an input that extends its last one
/// and that a restored conversation rebuilds; the reads after the stop show only in how long the
/// output stayed the same. A second answer without a call is followed by a read again.
#[test]
fn a_prompt_to_the_subtask_cancels_the_read_after_the_stop_and_reaches_the_subagent() {
    let later = || {
        vec![
            answer(&["It is listening on 3000 and needs nothing."]),
            answer(&["Yes, still listening."]),
        ]
    };
    let (harness, mut store, events) = past_its_time(later());
    let (after_stop, _, _) = wait_read(&events);
    harness.clock.advance(secs(120));
    let again = send(
        &harness,
        &mut store,
        vec![read_snapshot(&after_stop, "blk-1", LISTENING)],
    );
    let (pending, _, _) = wait_read(&again);
    harness.clock.advance(secs(30));

    let prompt = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "is it still up?")],
    );
    let (read, _, delay) = wait_read(&prompt);
    let restored = store.restored();
    let input = vec![read_snapshot(&read, "blk-1", LISTENING)];
    let events = send(&harness, &mut store, input.clone());
    let after_restore = Harness::new(later()[1..].to_vec());
    after_restore.clock.advance(
        harness
            .clock
            .now()
            .duration_since(after_restore.clock.now())
            .unwrap(),
    );
    after_restore.run(with_commands(restored.request(inputs(input, None))));

    assert_eq!(
        writes(&prompt, &store.root().id),
        [
            format!("subtask: cancel {pending}, query is it still up?"),
            "subtask: read".to_owned(),
        ]
    );
    assert_eq!(
        delay,
        Delay::Duration(prost_types::Duration {
            seconds: 0,
            nanos: 0
        })
    );
    assert_eq!(model_calls_made(&harness), 3);
    assert_eq!(
        writes(&events, &store.root().id),
        [
            format!("subtask: result {read}"),
            "subtask: output".to_owned(),
            "subtask: read".to_owned(),
        ]
    );
    assert_eq!(transaction_actions(&events), ["begin", "commit"]);
    let (_, _, next_delay) = wait_read(&events);
    assert_eq!(next_delay, Delay::OnCompletion(()));
    let first = chat_messages_sent(&harness, 1);
    let next = chat_messages_sent(&harness, 2);
    assert_extends(&first, &next);
    assert_eq!(
        next[2..],
        [
            json!({
                "role": "assistant",
                "content": "It is listening on 3000 and needs nothing."
            }),
            json!({
                "role": "user",
                "content": "is it still up?\n\nThe command is still running.\n\
                            Running for: 7 min 32 s\nExpected to take: 5 min\n\
                            Output unchanged for at least: 7 min 30 s\n\
                            Output so far, with `<|cursor|>` where the cursor is:\n\
                            listening on 3000\n<|cursor|>"
            }),
        ]
    );
    assert_eq!(
        chat_messages_sent(&after_restore, 0),
        next,
        "a restored conversation rebuilds the same input"
    );
    assert_eq!(carried(&store), ["root", "subtask"]);
}

/// Before the deadline, a prompt to the subtask brings the subagent in; once it spoke, a resume
/// cancels the read that followed its answer, reads at once, and a read that comes back still
/// running goes to it, not on waiting.
#[test]
fn once_the_subagent_spoke_every_read_is_at_once_and_every_snapshot_goes_to_it() {
    let harness = Harness::new(vec![
        running(RUN_ARGS),
        answer(&["It is up."]),
        answer(&["Still up."]),
    ]);
    let (mut store, run_id) = command_started(&harness);
    let hop = send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );
    wait_read(&hop);
    harness.clock.advance(secs(20));
    let prompt = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "is it up?")],
    );
    let (read, _, _) = wait_read(&prompt);
    harness.clock.advance(secs(1));
    let answered = send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );
    let (after_stop, _, _) = wait_read(&answered);
    assert_eq!(
        model_calls_made(&harness),
        2,
        "the subagent answered the prompt"
    );
    harness.clock.advance(secs(10));

    let resumed = harness.run(with_commands(store.request(resume_input())));
    store.apply(&resumed);
    let (read, _, delay) = wait_read(&resumed);
    send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );

    assert_eq!(
        writes(&resumed, &store.root().id),
        [
            format!("subtask: cancel {after_stop}"),
            "subtask: read".to_owned()
        ]
    );
    assert_eq!(
        delay,
        Delay::Duration(prost_types::Duration {
            seconds: 0,
            nanos: 0
        }),
        "the wait is over for good"
    );
    assert_eq!(model_calls_made(&harness), 3);
    assert_eq!(texts(store.subtask()), ["It is up.", "Still up."]);
    let sent = chat_messages_sent(&harness, 1);
    assert_eq!(
        sent[1],
        json!({
            "role": "user",
            "content": "Task: Wait for this command to end.\n\nCommand:\nnpm run dev\n\n\
                        Expected to take: 5 min\n\nis it up?\n\nThe command is still running.\n\
                        Running for: 23 s\nExpected to take: 5 min\n\
                        Output unchanged for at least: 21 s\n\
                        Output so far, with `<|cursor|>` where the cursor is:\n\
                        listening on 3000\n<|cursor|>"
        })
    );
}

/// The user gives the command back with a resume, and the hand-over's result arrives with that of
/// the read the resume sends, in either order.
#[test]
fn a_hand_over_waits_for_its_own_result_and_reads_as_given_back_with_the_read_s_state() {
    for transfer_first in [true, false] {
        let (harness, mut store, events) = past_its_time(vec![
            calling_after(
                "It asks for a password.",
                &[(
                    "h1",
                    "hand_over_to_user",
                    r#"{"reason": "Type the database password."}"#,
                )],
                "tool_calls",
            ),
            answer(&["The user typed it; it is running."]),
        ]);
        let (hand_over_id, hand_over) = subagent_call(&events, &store);
        assert_eq!(
            hand_over,
            Tool::TransferShellCommandControlToUser(
                api::message::tool_call::TransferShellCommandControlToUser {
                    reason: "Type the database password.".to_owned()
                }
            )
        );
        harness.clock.advance(secs(40));

        let resumed = harness.run(with_commands(store.request(resume_input())));
        store.apply(&resumed);
        let (read, _, delay) = wait_read(&resumed);
        let results = if transfer_first {
            vec![
                handed_back(&hand_over_id, "migrating…\n<|cursor|>"),
                read_snapshot(&read, "blk-1", "migrating…\n<|cursor|>"),
            ]
        } else {
            vec![
                read_snapshot(&read, "blk-1", "migrating…\n<|cursor|>"),
                handed_back(&hand_over_id, "migrating…\n<|cursor|>"),
            ]
        };
        send(&harness, &mut store, results);

        assert_eq!(
            writes(&resumed, &store.root().id),
            ["subtask: read"],
            "the hand-over gets no cancel"
        );
        assert_eq!(
            delay,
            Delay::Duration(prost_types::Duration {
                seconds: 0,
                nanos: 0
            })
        );
        assert_eq!(
            texts(store.subtask()),
            [
                "It asks for a password.",
                "The user typed it; it is running."
            ]
        );
        let sent = chat_messages_sent(&harness, 2);
        let [.., tool, state] = sent.as_slice() else {
            panic!("expected the hand-over's result and the state, got {sent:?}");
        };
        assert_eq!(
            *tool,
            json!({
                "role": "tool",
                "tool_call_id": "h1",
                "content": "The user has given control of the command back to you."
            }),
            "transfer first: {transfer_first}"
        );
        assert_eq!(state["role"], "user");
        assert!(
            state["content"]
                .as_str()
                .unwrap()
                .ends_with("cursor is:\nmigrating…\n<|cursor|>"),
            "{state}"
        );
    }
}

#[test]
fn a_hand_over_given_back_without_a_read_carries_the_state_itself() {
    let (harness, mut store, events) = past_its_time(vec![
        calling_after(
            "It asks for a password.",
            &[(
                "h1",
                "hand_over_to_user",
                r#"{"reason": "Type the password."}"#,
            )],
            "tool_calls",
        ),
        answer(&["It runs on."]),
    ]);
    let (hand_over_id, _) = subagent_call(&events, &store);

    send(
        &harness,
        &mut store,
        vec![handed_back(&hand_over_id, "migrating…\n<|cursor|>")],
    );

    let sent = chat_messages_sent(&harness, 2);
    let tool = sent.last().unwrap();
    assert_eq!(tool["role"], "tool");
    let content = tool["content"].as_str().unwrap();
    assert!(
        content.starts_with(
            "The user has given control of the command back to you.\n\n\
             The command is still running.\n"
        ) && content.ends_with("cursor is:\nmigrating…\n<|cursor|>"),
        "{content}"
    );
}

/// A result that saw the command end closes the subtask whatever comes with it, and a read still
/// out gets its cancel.
#[test]
fn a_hand_over_that_saw_the_command_end_closes_the_subtask_while_the_read_waits() {
    for read_comes_too in [false, true] {
        let (harness, mut store, events) = past_its_time(vec![
            calling_after(
                "It asks for a password.",
                &[(
                    "h1",
                    "hand_over_to_user",
                    r#"{"reason": "Type the password."}"#,
                )],
                "tool_calls",
            ),
            answer(&["The migration finished."]),
        ]);
        let (hand_over_id, _) = subagent_call(&events, &store);
        let resumed = harness.run(with_commands(store.request(resume_input())));
        store.apply(&resumed);
        let (read, _, _) = wait_read(&resumed);
        let mut results = Vec::new();
        if read_comes_too {
            results.push(read_snapshot(&read, "blk-1", LISTENING));
        }
        results.push(hand_over_finished(&hand_over_id, "done\n"));

        let events = send(&harness, &mut store, results);

        let subtask_writes = if read_comes_too {
            format!("subtask: result {read}, result {hand_over_id}")
        } else {
            format!("subtask: cancel {read}, result {hand_over_id}")
        };
        assert_eq!(
            writes(&events, &store.root().id),
            [
                subtask_writes,
                "root: subagent result".to_owned(),
                "root: output".to_owned(),
            ]
        );
        assert_eq!(closing_payload(&events)["outcome"], "ended");
        assert_eq!(
            model_calls_made(&harness),
            3,
            "the subagent is not called again"
        );
        assert_eq!(carried(&store), ["root"]);
    }
}

/// A request in which the CLI agent's slot names the model at a second endpoint, or names one no
/// endpoint has.
fn with_cli_model(mut request: api::Request, cli_agent: &str) -> api::Request {
    let settings = request.settings.as_mut().unwrap();
    settings
        .custom_model_providers
        .as_mut()
        .unwrap()
        .providers
        .push(provider(
            "http://127.0.0.1:8124/v1",
            "",
            CustomEndpointSchema::OpenaiChatCompletions,
            &[("cli-model", "cli-key")],
        ));
    settings.model_config.as_mut().unwrap().cli_agent = cli_agent.to_owned();
    request
}

#[test]
fn the_subagent_calls_the_cli_agent_s_model_or_else_the_base_model() {
    for (cli_agent, url, model) in [
        (
            "cli-key",
            "http://127.0.0.1:8124/v1/chat/completions",
            "cli-model",
        ),
        (
            "no-such-key",
            "http://127.0.0.1:8123/v1/chat/completions",
            MODEL,
        ),
        ("", "http://127.0.0.1:8123/v1/chat/completions", MODEL),
    ] {
        let harness = Harness::new(vec![
            running(RUN_ARGS),
            answer(&["It waits; nothing to do."]),
            answer(&["It ended."]),
        ]);
        let run = |store: &Store, items| {
            with_cli_model(with_commands(store.request(inputs(items, None))), cli_agent)
        };
        let (mut store, run_id) = command_started(&harness);
        let hop = harness.run(run(
            &store,
            vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
        ));
        store.apply(&hop);
        let (read, _, _) = wait_read(&hop);
        harness.clock.advance(secs(300));

        let events = harness.run(run(&store, vec![read_snapshot(&read, "blk-1", LISTENING)]));
        store.apply(&events);
        let resumed = harness.run(with_cli_model(
            with_commands(store.request(resume_input())),
            cli_agent,
        ));
        store.apply(&resumed);
        let (read, _, _) = wait_read(&resumed);
        let closed = harness.run(run(&store, vec![read_finished(&read, "blk-1", "bye\n", 0)]));

        let requests = harness.transport.requests();
        assert_eq!(requests[1].url.as_str(), url, "{cli_agent:?}");
        assert_eq!(
            harness.transport.bodies()[1]["model"],
            model,
            "{cli_agent:?}"
        );
        assert_eq!(
            chat_messages_sent(&harness, 1)[0]["content"],
            prompt::cli_subagent_prompt(&PromptValues {
                product_name: PRODUCT,
                model_name: model,
            })
        );
        assert_eq!(
            requests[2].url.as_str(),
            "http://127.0.0.1:8123/v1/chat/completions",
            "the main model answers once the command's end closed the subtask"
        );
        assert_eq!(harness.transport.bodies()[2]["model"], MODEL);
        let usage = |events: &[api::ResponseEvent]| -> Vec<String> {
            finished(events)
                .token_usage
                .iter()
                .map(|usage| usage.model_id.clone())
                .collect()
        };
        assert_eq!(usage(&events), [model], "{cli_agent:?}");
        assert_eq!(usage(&closed), [MODEL], "{cli_agent:?}");
    }
}

/// A client that offers the CLI agent no way to read the command leaves no one to hand the command
/// to: past its deadline the harness reads on, read after read, until the command ends. A read that
/// comes back still running long before its time, for no reason the client gives, stops the reading
/// with the subtask left open, and a resume reads again.
#[test]
fn without_a_read_for_the_cli_agent_the_harness_reads_on_past_the_deadline_until_the_end() {
    let harness = Harness::new(vec![running(RUN_ARGS), answer(&["It ended."])]);
    let send_without_cli_read = |store: &mut Store, input| {
        let events = harness.run(declaring_for_cli_agent(
            with_commands(store.request(input)),
            &[api::ToolType::WriteToLongRunningShellCommand],
        ));
        store.apply(&events);
        events
    };
    let (mut store, run_id) = command_started(&harness);
    let hop = send_without_cli_read(
        &mut store,
        inputs(
            vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
            None,
        ),
    );
    let (first, _, _) = wait_read(&hop);
    harness.clock.advance(secs(300));

    let past = send_without_cli_read(
        &mut store,
        inputs(
            vec![read_snapshot(&first, "blk-1", "still listening")],
            None,
        ),
    );
    let (second, _, past_delay) = wait_read(&past);
    harness.clock.advance(secs(120));
    let again = send_without_cli_read(
        &mut store,
        inputs(
            vec![read_snapshot(&second, "blk-1", "still listening")],
            None,
        ),
    );
    let (third, _, again_delay) = wait_read(&again);
    harness.clock.advance(secs(10));
    store.may_stop_watching = true;
    let early = send_without_cli_read(
        &mut store,
        inputs(
            vec![read_output_snapshot(&third, snapshot("still listening"))],
            None,
        ),
    );
    store.may_stop_watching = false;
    let open = carried(&store);
    let resumed = send_without_cli_read(&mut store, resume_input());
    let (fourth, _, resumed_delay) = wait_read(&resumed);
    let events = send_without_cli_read(
        &mut store,
        inputs(vec![read_finished(&fourth, "blk-1", "bye\n", 0)], None),
    );

    assert_eq!(
        [past_delay, again_delay],
        [Delay::OnCompletion(()), Delay::OnCompletion(())],
        "past the deadline, each read waits for the command to end"
    );
    assert_eq!(
        writes(&early, &store.root().id),
        [format!("subtask: result {third}")],
        "a read back early stops the reading, and nothing closes the subtask"
    );
    assert!(added_calls(&early).is_empty());
    assert_eq!(open, ["root", "subtask"]);
    assert_eq!(
        resumed_delay,
        Delay::Duration(prost_types::Duration {
            seconds: 0,
            nanos: 0
        })
    );
    assert_eq!(
        model_calls_made(&harness),
        2,
        "no model is called until the command ended"
    );
    assert_eq!(closing_payload(&events)["outcome"], "ended");
    assert_eq!(
        chat_messages_sent(&harness, 1)[0]["content"],
        prompt::system_prompt(&PromptValues {
            product_name: PRODUCT,
            model_name: MODEL,
        })
    );
    assert_eq!(only_tool_text(&harness), "Exit code: 0\nOutput:\nbye");
    assert_eq!(carried(&store), ["root"]);
}

/// A failed call of the subagent's model ends with the card the main loop shows, and the subtask
/// stays open for the next prompt to it.
#[test]
fn a_failed_subagent_call_ends_with_its_card_and_leaves_the_subtask_open() {
    let (harness, store, events) = past_its_time(vec![Canned::status(401, "{}")]);

    assert_eq!(model_calls_made(&harness), 2);
    assert!(!card(&events).actions.is_empty());
    assert_eq!(carried(&store), ["root", "subtask"]);
}

#[path = "lib_standing_tests.rs"]
mod standing;

#[path = "lib_interactive_tests.rs"]
mod interactive;

#[path = "lib_question_tests.rs"]
mod question;
