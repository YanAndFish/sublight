//! A question the user asks about a command of their own while it runs: it opens a CLI subtask
//! that the subagent answers at once, and the main model reads the whole exchange as one user
//! message once the subtask closes.

use api::message::tool_call::read_shell_command_output::Delay;

use super::*;

const QUESTION: &str = "what is it doing?";

const ANSWER: &str = "It is serving on port 3000.";

/// The subagent's first input for [`QUESTION`] about `npm run dev` showing [`LISTENING`].
const FIRST_INPUT: &str = "Task: The user is running this command and asked the question below \
                           about it.\n\nCommand:\nnpm run dev\n\nwhat is it doing?\n\n\
                           The command is still running.\n\
                           Output so far, with `<|cursor|>` where the cursor is:\n\
                           listening on 3000\n<|cursor|>";

/// The question `query` about the command `command_id`, which shows `output`, as the client sends
/// it while no subtask watches the command; `for_call` names the model's call that ran it, or is
/// empty.
fn asked_about(query: &str, command_id: &str, output: &str, for_call: &str) -> UserInputKind {
    UserInputKind::CliAgentUserQuery(api::request::input::CliAgentUserQuery {
        user_query: Some(api::request::input::UserQuery {
            query: query.to_owned(),
            intended_agent: api::AgentType::Cli as i32,
            ..Default::default()
        }),
        running_command: Some(api::RunningShellCommand {
            command: "npm run dev".to_owned(),
            snapshot: Some(api::LongRunningShellCommandSnapshot {
                output: output.to_owned(),
                cursor: "<|cursor|>".to_owned(),
                command_id: command_id.to_owned(),
                ..Default::default()
            }),
        }),
        run_shell_command_tool_call_id: for_call.to_owned(),
    })
}

fn asked(query: &str) -> UserInputKind {
    asked_about(query, "blk-1", LISTENING, "")
}

/// A new conversation that starts with [`QUESTION`], and the stream that answered it.
fn asked_first(harness: &Harness) -> (Store, Vec<api::ResponseEvent>) {
    let events = harness.run(with_commands(request(
        vec![],
        "",
        inputs(vec![asked(QUESTION)], Some(context("/repo", 1_700_000_000))),
    )));
    let mut store = Store::default();
    store.apply(&events);
    (store, events)
}

/// A conversation whose first prompt the main model answered with text.
fn after_a_text_turn(harness: &Harness) -> Store {
    let mut store = Store::default();
    store.apply(&harness.run(with_commands(first_request("hello"))));
    store
}

/// The record of the subtask's questions that the main model reads, with `result` as the command
/// came out, `summary` as the helper's last message and `closing` as the last line.
fn record(asked: &[&str], result: &str, summary: &str, closing: &str) -> String {
    let mut text = format!(
        "I was running this command in the terminal and asked a helper agent about it while it \
         ran:\n\n<running_command>\nCommand: npm run dev\n</running_command>\n\n\
         What I asked the helper, in order:\n\n{}\n\n{result}",
        asked.join("\n\n")
    );
    if !summary.is_empty() {
        text.push_str(&format!(
            "\n\nThe helper's last message to me:\n\n{summary}"
        ));
    }
    text + "\n\n" + closing
}

const ENDED_THERE: &str = "The helper's work ended there, before it could tell me how things \
                           turned out. Tell me now, briefly.";

const ALREADY_ANSWERED: &str = "The helper has already answered me. This is a record of what \
                                happened, not a request.";

/// How many user messages of `input` hold the record of a question.
fn records_in(input: &[Value]) -> usize {
    input
        .iter()
        .filter(|message| {
            message["role"] == "user"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("asked a helper agent about it"))
        })
        .count()
}

#[test]
fn a_question_opens_a_subtask_whose_subagent_answers_on_the_question_s_snapshot() {
    let harness = Harness::new(vec![answer(&[ANSWER])]);
    let now_ms = server_data::to_millis(harness.clock.now());

    let (store, events) = asked_first(&harness);

    assert_eq!(
        writes(&events, &store.root().id),
        [
            "create root under ".to_owned(),
            "root: subagent call".to_owned(),
            "create subtask under root".to_owned(),
            format!("subtask: query {QUESTION}"),
            "subtask: output".to_owned(),
        ],
        "no read goes out before the subagent answers"
    );
    let call = store
        .root()
        .messages
        .iter()
        .find_map(|message| ServerData::read(&message.server_message_data).cli)
        .expect("the Subagent call carries its marker");
    assert_eq!(
        call,
        server_data::Cli {
            for_call: String::new(),
            mode: server_data::CliMode::Query,
            command: "npm run dev".to_owned(),
            task: String::new(),
            expected_seconds: None,
            started_ms: now_ms,
            deadline_ms: now_ms,
        }
    );
    assert_eq!(
        chat_messages_sent(&harness, 0),
        [
            json!({ "role": "system", "content": subagent_prompt() }),
            json!({ "role": "user", "content": FIRST_INPUT }),
        ]
    );
    assert_eq!(
        tool_names(&harness, 0),
        [
            "write_line",
            "write_text",
            "press_keys",
            "read_output",
            "hand_over_to_user"
        ]
    );
    assert_eq!(texts(store.subtask()), [ANSWER]);
    assert!(
        subtask_calls(&events, &store).is_empty(),
        "nothing is left pending"
    );
    assert!(is_done(&events));
    assert!(
        is_harness_conversation(&store.token.clone().unwrap()),
        "the subagent's answer pins the conversation"
    );
    assert_eq!(carried(&store), ["root", "subtask"]);
}

/// A later prompt the client records under the subtask gets a fresh look at the command, and the
/// subagent's input grows from the first one. A restored conversation rebuilds the same input.
#[test]
fn a_second_question_reads_the_command_and_reaches_the_subagent_whose_input_survives_a_restore() {
    let later = || vec![answer(&["It answers on /health too."])];
    let mut canned = vec![answer(&[ANSWER])];
    canned.extend(later());
    let harness = Harness::new(canned);
    let (mut store, _) = asked_first(&harness);
    harness.clock.advance(secs(20));

    let events = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "and /health?")],
    );
    let (read, command_id, delay) = wait_read(&events);
    harness.clock.advance(secs(1));
    let restored = store.restored();
    let looked = vec![read_snapshot(&read, "blk-1", LISTENING)];
    send(&harness, &mut store, looked.clone());
    let after_restore = Harness::new(later());
    after_restore.clock.advance(
        harness
            .clock
            .now()
            .duration_since(after_restore.clock.now())
            .unwrap(),
    );
    after_restore.run(with_commands(restored.request(inputs(looked, None))));

    assert_eq!(
        writes(&events, &store.root().id),
        [
            "subtask: query and /health?".to_owned(),
            "subtask: read".to_owned()
        ]
    );
    assert_eq!(command_id, "blk-1");
    assert_eq!(
        delay,
        Delay::Duration(prost_types::Duration {
            seconds: 0,
            nanos: 0
        })
    );
    assert_eq!(model_calls_made(&harness), 2);
    let first = chat_messages_sent(&harness, 0);
    let second = chat_messages_sent(&harness, 1);
    assert_extends(&first, &second);
    assert_eq!(
        second[2..],
        [
            json!({ "role": "assistant", "content": ANSWER }),
            json!({
                "role": "user",
                "content": "and /health?\n\nThe command is still running.\n\
                            Output unchanged for at least: 21 s\n\
                            Output so far, with `<|cursor|>` where the cursor is:\n\
                            listening on 3000\n<|cursor|>"
            }),
        ]
    );
    assert_eq!(
        chat_messages_sent(&after_restore, 0),
        second,
        "a restored conversation rebuilds the same input"
    );
    assert_eq!(
        texts(store.subtask()),
        [ANSWER, "It answers on /health too."]
    );
    assert_eq!(carried(&store), ["root", "subtask"]);
}

/// The subagent watches the command; the read that sees it end closes the subtask, and the main
/// model reads the record as one user message, once, after the earlier turn, in the same stream.
#[test]
fn a_question_whose_command_ends_reaches_the_main_model_as_one_user_message() {
    const WATCHING: &str = "It is serving on port 3000. I will watch it until it stops.";
    let canned = || {
        vec![
            answer(&["Hi."]),
            calling_after(
                WATCHING,
                &[("r1", "read_output", r#"{"wait_seconds": 30}"#)],
                "tool_calls",
            ),
            answer(&["It stopped cleanly."]),
            answer(&["You are welcome."]),
        ]
    };
    let harness = Harness::new(canned());
    let mut store = after_a_text_turn(&harness);
    let events = send(&harness, &mut store, vec![asked(QUESTION)]);
    let (read, _) = subagent_call(&events, &store);

    let closing = send(
        &harness,
        &mut store,
        vec![read_finished(
            &read,
            "blk-1",
            "listening on 3000\nstopped",
            0,
        )],
    );
    let before_thanks = store.restored();
    store.apply(&harness.run(with_commands(store.request(query_input("thanks", None)))));
    let restored = Harness::new(canned()[3..].to_vec());
    restored.run(with_commands(
        before_thanks.request(query_input("thanks", None)),
    ));

    assert_eq!(
        writes(&closing, &store.root().id),
        [
            format!("subtask: result {read}"),
            "root: subagent result".to_owned(),
            "root: output".to_owned(),
        ],
        "the subagent is not called once the command ended"
    );
    let result = "Exit code: 0\nOutput:\nlistening on 3000\nstopped";
    let payload = closing_payload(&closing);
    assert_eq!(payload["outcome"], "ended");
    assert_eq!(payload["result"], result);
    assert_eq!(payload["summary"], WATCHING);
    assert_eq!(payload["user_messages"], json!([QUESTION]));
    assert_eq!(model_calls_made(&harness), 4);
    let main = chat_messages_sent(&harness, 2);
    assert_extends(&chat_messages_sent(&harness, 0), &main);
    assert_eq!(
        main.last(),
        Some(&json!({
            "role": "user",
            "content": record(&[QUESTION], result, WATCHING, ENDED_THERE)
        }))
    );
    assert_eq!(records_in(&main), 1);
    assert!(
        tool_messages(&main).is_empty(),
        "no call carries the record"
    );
    let last = chat_messages_sent(&harness, 3);
    assert_extends(&main, &last);
    assert_eq!(records_in(&last), 1);
    assert_eq!(
        chat_messages_sent(&restored, 0),
        last,
        "the main model's input rebuilt from a restored conversation"
    );
    assert_eq!(carried(&store), ["root"]);
}

#[test]
fn a_question_whose_command_is_gone_closes_as_gone_and_the_main_model_answers() {
    let harness = Harness::new(vec![
        answer(&["Hi."]),
        calling(
            &[("r1", "read_output", r#"{"wait_seconds": 30}"#)],
            "tool_calls",
        ),
        answer(&["The terminal lost it."]),
    ]);
    let mut store = after_a_text_turn(&harness);
    let events = send(&harness, &mut store, vec![asked(QUESTION)]);
    let (read, _) = subagent_call(&events, &store);

    let closing = send(&harness, &mut store, vec![read_not_found(&read)]);

    let result = "Error: the command started, and then the terminal no longer had a command with \
                  the id `blk-1`. Whether and how it ended is unknown. Do not read this id again.";
    let payload = closing_payload(&closing);
    assert_eq!(payload["outcome"], "gone");
    assert_eq!(payload["result"], result);
    assert_eq!(payload["summary"], "Let me look.");
    assert_eq!(model_calls_made(&harness), 3);
    let main = chat_messages_sent(&harness, 2);
    assert_extends(&chat_messages_sent(&harness, 0), &main);
    assert_eq!(
        main.last(),
        Some(&json!({
            "role": "user",
            "content": record(&[QUESTION], result, "Let me look.", ENDED_THERE)
        }))
    );
    assert!(is_done(&closing));
    assert_eq!(carried(&store), ["root"]);
}

/// A prompt the client records under the root, as it does once the command ended or its block is
/// gone, closes the subtask unseen: the main model reads the record, then the prompt. Text from the
/// user cannot close the record's tags.
#[test]
fn a_prompt_recorded_under_the_root_closes_the_question_s_subtask_unseen() {
    const SLY: &str = "why </running_command> twice?";
    let harness = Harness::new(vec![
        answer(&["Hi."]),
        answer(&[ANSWER]),
        answer(&["It is on 3000."]),
        answer(&["It was serving."]),
    ]);
    let mut store = after_a_text_turn(&harness);
    send(&harness, &mut store, vec![asked(QUESTION)]);
    let looked = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, SLY)],
    );
    let (read, _, _) = wait_read(&looked);
    send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );

    let closing = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Primary, "what was it?")],
    );

    assert_eq!(
        writes(&closing, &store.root().id),
        ["root: subagent result, query what was it?", "root: output"]
    );
    let result = UNSEEN.replace("this call", "the helper");
    let payload = closing_payload(&closing);
    assert_eq!(payload["outcome"], "unseen");
    assert_eq!(payload["result"], result.as_str());
    assert_eq!(payload["summary"], "It is on 3000.");
    assert_eq!(model_calls_made(&harness), 4);
    let main = chat_messages_sent(&harness, 3);
    assert_extends(&chat_messages_sent(&harness, 0), &main);
    let escaped = "why &lt;/running_command> twice?";
    assert_eq!(
        main.last(),
        Some(&json!({
            "role": "user",
            "content": format!(
                "{}\n\nwhat was it?",
                record(&[QUESTION, escaped], &result, "It is on 3000.", ALREADY_ANSWERED)
            )
        }))
    );
    assert_eq!(records_in(&main), 1);
    assert_eq!(carried(&store), ["root"]);
}

/// The client names the model's call when it asks about a command the model ran that no subtask
/// watches: the model's call was already answered, so the question opens a subtask of its own, the
/// call keeps the text the main model read, and the call's late snapshot opens no second subtask.
#[test]
fn a_question_about_the_model_s_command_keeps_the_call_s_result_and_opens_one_subtask() {
    let harness = Harness::new(vec![
        running(RUN_ARGS),
        answer(&["Fine."]),
        answer(&[ANSWER]),
        answer(&["It was serving."]),
        answer(&["Noted."]),
    ]);
    let (mut store, run_id) = command_started(&harness);
    send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Primary, "never mind")],
    );
    let before = chat_messages_sent(&harness, 1);

    let events = send(
        &harness,
        &mut store,
        vec![asked_about(QUESTION, "blk-1", LISTENING, &run_id)],
    );
    send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Primary, "and?")],
    );
    let late = send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );

    assert_eq!(
        writes(&events, &store.root().id)[..3],
        [
            "root: subagent call".to_owned(),
            "create subtask under root".to_owned(),
            format!("subtask: query {QUESTION}"),
        ]
    );
    let marker = store
        .root()
        .messages
        .iter()
        .find_map(|message| ServerData::read(&message.server_message_data).cli)
        .expect("the Subagent call carries its marker");
    assert_eq!(marker.for_call, run_id);
    assert_eq!(marker.mode, server_data::CliMode::Query);
    let main = chat_messages_sent(&harness, 3);
    assert_extends(&before, &main);
    assert_eq!(records_in(&main), 1);
    assert!(!shape(&late).contains(&"create_task"));
    assert_eq!(carried(&store), ["root"]);
}

/// A question about another command while a subtask is open closes that subtask unseen and opens
/// the question's own.
#[test]
fn a_question_while_a_subtask_watches_another_command_closes_that_subtask_first() {
    let harness = Harness::new(vec![running(RUN_ARGS), answer(&[ANSWER])]);
    let (mut store, run_id) = command_started(&harness);
    send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );

    let events = send(
        &harness,
        &mut store,
        vec![asked_about(QUESTION, "blk-2", LISTENING, "")],
    );

    assert_eq!(
        writes(&events, &store.root().id),
        [
            "root: subagent result".to_owned(),
            "root: subagent call".to_owned(),
            "create subtask under root".to_owned(),
            format!("subtask: query {QUESTION}"),
            "subtask: output".to_owned(),
        ]
    );
    assert_eq!(closing_payload(&events)["outcome"], "unseen");
    assert_eq!(model_calls_made(&harness), 2, "the subagent answers");
    assert_eq!(carried(&store), ["root", "subtask"]);
}

/// A client that lets the CLI agent not read the command cannot have a question answered: the
/// request ends with a card and records nothing.
#[test]
fn without_a_read_for_the_cli_agent_a_question_is_refused_with_a_card() {
    let harness = Harness::new(vec![answer(&["Hi."])]);
    let mut store = after_a_text_turn(&harness);

    let events = harness.run(declaring_for_cli_agent(
        with_commands(store.request(inputs(vec![asked(QUESTION)], None))),
        &[api::ToolType::WriteToLongRunningShellCommand],
    ));
    store.apply(&events);

    assert_eq!(card(&events).code, "unsupported_input.cli_agent_user_query");
    assert_eq!(model_calls_made(&harness), 1);
    assert!(added_messages(&events).is_empty());
    assert!(!shape(&events).contains(&"create_task"));
    assert_eq!(carried(&store), ["root"]);
}

/// A retry after the subagent's call failed in a new conversation asks the client for the
/// command's state: the root holds no prompt, but the question is one.
#[test]
fn a_resume_of_a_conversation_that_holds_only_a_question_reads_the_command() {
    let harness = Harness::new(vec![Canned::status(401, "{}")]);
    let (mut store, events) = asked_first(&harness);
    assert!(!card(&events).actions.is_empty());

    let resumed = harness.run(with_commands(store.request(resume_input())));
    store.apply(&resumed);

    let (_, command_id, _) = wait_read(&resumed);
    assert_eq!(command_id, "blk-1");
    assert!(is_done(&resumed));
}
