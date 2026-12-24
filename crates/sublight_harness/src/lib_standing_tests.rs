//! What a request does about a command under a subtask follows from what the subtask's history
//! holds, not from the request alone: a request that failed or was refused leaves its inputs there,
//! and the next one goes on from them.

use super::*;

/// A conversation whose command runs under a subtask that `arguments` opened, waiting on its first
/// read; the protocol id of that read, and how long it waits.
fn waiting_on(arguments: &str, later: Vec<Canned>) -> (Harness, Store, String, Delay) {
    let mut canned = vec![running(arguments)];
    canned.extend(later);
    let harness = Harness::new(canned);
    let (mut store, run_id) = command_started(&harness);
    let hop = send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );
    let (read, _, delay) = wait_read(&hop);
    (harness, store, read, delay)
}

pub(super) fn waiting(later: Vec<Canned>) -> (Harness, Store, String) {
    let (harness, store, read, _) = waiting_on(RUN_ARGS, later);
    (harness, store, read)
}

/// A conversation in which the subagent handed the command to the user, who has not given it back,
/// and the hand-over's protocol id.
fn handed_over(later: Vec<Canned>) -> (Harness, Store, String) {
    let mut canned = vec![calling_after(
        "It asks for a password.",
        &[(
            "h1",
            "hand_over_to_user",
            r#"{"reason": "Type the password."}"#,
        )],
        "tool_calls",
    )];
    canned.extend(later);
    let (harness, store, events) = past_its_time(canned);
    let (hand_over_id, _) = subagent_call(&events, &store);
    harness.clock.advance(secs(10));
    (harness, store, hand_over_id)
}

pub(super) fn resume(harness: &Harness, store: &mut Store) -> Vec<api::ResponseEvent> {
    let events = harness.run(with_commands(store.request(resume_input())));
    store.apply(&events);
    events
}

/// The request that brings `items` while no model endpoint is configured.
fn refused(harness: &Harness, store: &mut Store, items: Vec<UserInputKind>) {
    let events = collect(refuse(
        with_commands(store.request(inputs(items, None))),
        ResolveError::NoEndpointConfigured,
        harness.env(),
    ));
    assert_eq!(card(&events).code, "no_endpoint");
    store.apply(&events);
}

pub(super) const AT_ONCE: Delay = Delay::Duration(prost_types::Duration {
    seconds: 0,
    nanos: 0,
});

#[test]
fn a_resume_reads_at_once_when_the_user_wrote_to_the_subtask_before() {
    let (harness, mut store, _) = waiting(vec![answer(&["It is up."])]);
    harness.clock.advance(secs(20));
    send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "is it up?")],
    );
    harness.clock.advance(secs(5));

    let resumed = resume(&harness, &mut store);
    let (read, _, delay) = wait_read(&resumed);
    send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );

    assert_eq!(delay, AT_ONCE);
    assert_eq!(texts(store.subtask()), ["It is up."]);
}

/// The first call of the subagent fails before any output. Whatever brought the subagent in, a
/// retry reads the command at once and calls the subagent again, long before the deadline.
#[test]
fn a_retry_calls_the_subagent_again_after_its_first_call_failed() {
    for asked_by_prompt in [true, false] {
        let (harness, mut store, first_read) =
            waiting(vec![Canned::status(401, "{}"), answer(&["It is up."])]);
        harness.clock.advance(secs(20));
        let read = if asked_by_prompt {
            let prompt = send(
                &harness,
                &mut store,
                vec![prompt_for(api::AgentType::Cli, "is it up?")],
            );
            wait_read(&prompt).0
        } else {
            first_read
        };
        let failed = send(
            &harness,
            &mut store,
            vec![read_snapshot(&read, "blk-1", LISTENING)],
        );
        assert_eq!(card(&failed).code, "unauthorized");
        harness.clock.advance(secs(5));

        let retried = resume(&harness, &mut store);
        let (read, _, delay) = wait_read(&retried);
        send(
            &harness,
            &mut store,
            vec![read_output_snapshot(&read, snapshot(LISTENING))],
        );

        assert_eq!(delay, AT_ONCE, "asked by prompt: {asked_by_prompt}");
        assert_eq!(model_calls_made(&harness), 3);
        assert_eq!(texts(store.subtask()), ["It is up."]);
    }
}

/// A snapshot that came in its time while no endpoint was configured called for no subagent, so a
/// retry waits on.
#[test]
fn a_retry_waits_on_after_a_refused_request_whose_snapshot_came_within_the_wait() {
    let (harness, mut store, read) = waiting(Vec::new());
    harness.clock.advance(secs(120));
    refused(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );

    let resumed = resume(&harness, &mut store);

    assert_eq!(wait_read(&resumed).2, Delay::OnCompletion(()));
    assert_eq!(model_calls_made(&harness), 1);
}

/// A refused request stores the result that saw the command end. The next request, whatever it
/// brings, closes the subtask on it instead of reading a command that is over.
#[test]
fn the_end_a_refused_request_stored_closes_the_subtask_on_the_next_request() {
    let nexts = [
        ("retry", resume_input()),
        (
            "prompt under the root",
            inputs(
                vec![prompt_for(api::AgentType::Primary, "did it work?")],
                None,
            ),
        ),
        (
            "prompt under the subtask",
            inputs(vec![prompt_for(api::AgentType::Cli, "did it work?")], None),
        ),
    ];
    for (name, next) in nexts {
        let (harness, mut store, read) = waiting(vec![answer(&["It worked."])]);
        refused(
            &harness,
            &mut store,
            vec![read_finished(&read, "blk-1", "DEPLOYED\n", 0)],
        );

        let events = harness.run(with_commands(store.request(next)));
        store.apply(&events);

        assert!(added_calls(&events).is_empty(), "{name}");
        assert_eq!(closing_payload(&events)["outcome"], "ended", "{name}");
        assert_eq!(
            only_tool_text(&harness),
            "Exit code: 0\nOutput:\nDEPLOYED",
            "{name}"
        );
        assert_eq!(texts(store.root()).last().unwrap(), "It worked.", "{name}");
        assert_eq!(carried(&store), ["root"], "{name}");
    }
}

/// A prompt the client recorded under the root in a refused request says that nobody watches the
/// command any longer, then and on the retry that answers it.
#[test]
fn a_retry_answers_the_root_prompt_a_refused_request_stored() {
    let (harness, mut store, _) = waiting(vec![answer(&["Leaving it."])]);
    harness.clock.advance(secs(10));
    refused(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Primary, "never mind")],
    );

    let retried = resume(&harness, &mut store);

    assert!(added_calls(&retried).is_empty());
    assert_eq!(closing_payload(&retried)["outcome"], "unseen");
    let sent = chat_messages_sent(&harness, 1);
    assert_eq!(only_tool_text(&harness), UNSEEN);
    assert_eq!(
        sent.last().unwrap(),
        &json!({ "role": "user", "content": "never mind" })
    );
    assert_eq!(texts(store.root()).last().unwrap(), "Leaving it.");
    assert_eq!(carried(&store), ["root"]);
}

/// "Check now" returns the command's state before the read's time. It reaches the subagent however
/// much of the wait is over.
#[test]
fn check_now_brings_the_subagent_in_late_in_a_read_too() {
    const NINETY_SECONDS: &str = r#"{"command": "npm run dev", "expected_duration_seconds": 90}"#;
    for (arguments, delay, after) in [
        (RUN_ARGS, Delay::OnCompletion(()), 100),
        (
            NINETY_SECONDS,
            Delay::Duration(prost_types::Duration {
                seconds: 90,
                nanos: 0,
            }),
            50,
        ),
    ] {
        let (harness, mut store, read, first_delay) =
            waiting_on(arguments, vec![answer(&["It is up."])]);
        assert_eq!(first_delay, delay);
        harness.clock.advance(secs(after));

        send(
            &harness,
            &mut store,
            vec![read_snapshot(&read, "blk-1", LISTENING)],
        );

        assert_eq!(model_calls_made(&harness), 2, "after {after} s");
        assert_eq!(texts(store.subtask()), ["It is up."]);
    }
}

/// Once the subagent stopped, "Check now" asks it for another look, and the command stays watched.
#[test]
fn check_now_after_the_subagent_stopped_asks_it_again_and_the_reads_go_on() {
    let (harness, mut store, events) = past_its_time(vec![
        answer(&["It is up."]),
        answer(&["Still up."]),
        answer(&["The server stopped."]),
    ]);
    let (after_stop, _, _) = wait_read(&events);
    harness.clock.advance(secs(10));

    let checked = send(
        &harness,
        &mut store,
        vec![read_snapshot(&after_stop, "blk-1", LISTENING)],
    );
    let subagent_texts = texts(store.subtask());
    let (next, _, delay) = wait_read(&checked);
    let ended = send(
        &harness,
        &mut store,
        vec![read_finished(&next, "blk-1", "bye\n", 0)],
    );

    assert_eq!(subagent_texts, ["It is up.", "Still up."]);
    assert_eq!(delay, Delay::OnCompletion(()));
    assert_extends(
        &chat_messages_sent(&harness, 1),
        &chat_messages_sent(&harness, 2),
    );
    assert_eq!(closing_payload(&ended)["outcome"], "ended");
}

#[test]
fn a_blank_prompt_to_the_subtask_reaches_no_model() {
    let (harness, mut store, _) = waiting(vec![answer(&["It is up."]), answer(&["It ended."])]);
    let prompt = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, " ")],
    );
    let (read, _, _) = wait_read(&prompt);
    let looked = send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", LISTENING)],
    );
    let (read, _, _) = wait_read(&looked);

    let ended = send(
        &harness,
        &mut store,
        vec![read_finished(&read, "blk-1", "bye\n", 0)],
    );

    let subagent = chat_messages_sent(&harness, 1);
    assert!(
        subagent[1]["content"]
            .as_str()
            .unwrap()
            .contains("Expected to take: 5 min\n\nThe command is still running.\n"),
        "{subagent:#?}"
    );
    assert_eq!(closing_payload(&ended)["user_messages"], json!([]));
    let main = chat_messages_sent(&harness, 2);
    assert_eq!(main.last().unwrap()["role"], "tool", "{main:#?}");
}

const NO_WORD: &str = "The call ended without word from the user. They may still have control of \
                       the command, may have given it back, or may have declined to take it.";

/// The client withdraws a hand-over when the user writes, and the subagent hears that the user may
/// still have control. Should the hand-over's result come all the same, the command's end in it
/// closes the subtask.
#[test]
fn a_prompt_during_a_hand_over_is_answered_and_a_late_end_still_closes_the_subtask() {
    let (harness, mut store, hand_over_id) = handed_over(vec![
        answer(&["The one for the database."]),
        answer(&["The migration finished."]),
    ]);
    let prompt = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "which password?")],
    );
    let (read, _, _) = wait_read(&prompt);
    send(
        &harness,
        &mut store,
        vec![read_snapshot(&read, "blk-1", "Password: <|cursor|>")],
    );
    let open = carried(&store);

    let events = send(
        &harness,
        &mut store,
        vec![hand_over_finished(&hand_over_id, "done\n")],
    );

    let subagent = chat_messages_sent(&harness, 2);
    assert_eq!(
        tool_messages(&subagent),
        [&json!({ "role": "tool", "tool_call_id": "h1", "content": NO_WORD })]
    );
    assert_eq!(open, ["root", "subtask"]);
    assert_eq!(closing_payload(&events)["outcome"], "ended");
    assert_eq!(
        texts(store.root()).last().unwrap(),
        "The migration finished."
    );
    assert_eq!(carried(&store), ["root"]);
}

/// The read a resume sends can come back ahead of the hand-over's own result, which then still
/// counts: the command's end closes the subtask, and control given back asks for a fresh look.
#[test]
fn a_hand_over_s_result_that_comes_after_the_read_of_the_resume_still_counts() {
    for ended in [true, false] {
        let (harness, mut store, hand_over_id) =
            handed_over(vec![answer(&["It is migrating."]), answer(&["All done."])]);
        let resumed = resume(&harness, &mut store);
        let (read, _, _) = wait_read(&resumed);
        send(
            &harness,
            &mut store,
            vec![read_snapshot(&read, "blk-1", "migrating…")],
        );

        let late = if ended {
            hand_over_finished(&hand_over_id, "done\n")
        } else {
            handed_back(&hand_over_id, "migrating…")
        };
        let events = send(&harness, &mut store, vec![late]);

        if ended {
            assert_eq!(closing_payload(&events)["outcome"], "ended");
            assert_eq!(texts(store.root()).last().unwrap(), "All done.");
            assert_eq!(carried(&store), ["root"]);
        } else {
            assert_eq!(wait_read(&events).2, AT_ONCE);
            assert_eq!(carried(&store), ["root", "subtask"]);
        }
    }
}

/// One result found the command gone and another saw it end: it ended, whichever came first.
#[test]
fn an_end_counts_over_a_read_that_found_the_command_gone() {
    for end_first in [true, false] {
        let (harness, mut store, hand_over_id) = handed_over(vec![answer(&["All done."])]);
        let resumed = resume(&harness, &mut store);
        let (read, _, _) = wait_read(&resumed);
        let mut results = vec![
            hand_over_finished(&hand_over_id, "done\n"),
            read_not_found(&read),
        ];
        if !end_first {
            results.reverse();
        }

        let events = send(&harness, &mut store, results);

        assert_eq!(closing_payload(&events)["outcome"], "ended");
    }
}

/// The hand-over's snapshot and the read's come in one request, in either order, showing the same
/// new output. The subagent reads the same, and nothing of how long the output stayed the same.
#[test]
fn the_order_of_the_hand_over_s_snapshot_and_the_read_s_changes_nothing_for_the_subagent() {
    let state = |transfer_first: bool| {
        let (harness, mut store, hand_over_id) = handed_over(vec![answer(&["It is running."])]);
        let resumed = resume(&harness, &mut store);
        let (read, _, _) = wait_read(&resumed);
        harness.clock.advance(secs(1));
        let mut results = vec![
            handed_back(&hand_over_id, "migrating…"),
            read_snapshot(&read, "blk-1", "migrating…"),
        ];
        if !transfer_first {
            results.reverse();
        }
        send(&harness, &mut store, results);
        chat_messages_sent(&harness, 2)
    };

    let transfer_first = state(true);
    let read_first = state(false);

    assert_eq!(transfer_first, read_first);
    let last = transfer_first.last().unwrap()["content"].as_str().unwrap();
    assert_eq!(
        last,
        "The command is still running.\nRunning for: 5 min 13 s\nExpected to take: 5 min\n\
         Output so far:\nmigrating…"
    );
}

/// A client that offers the CLI agent no way to read the command: a prompt to the subtask is
/// answered from the snapshot the harness's read brings, "Check now" has no subagent to go to, and
/// the harness reads the command on to its end.
#[test]
fn without_a_read_for_the_cli_agent_a_prompt_is_still_answered_and_the_command_stays_watched() {
    let (harness, mut store, first_read) = waiting(vec![
        answer(&["It is up."]),
        answer(&["The server stopped."]),
    ]);
    let send_without_cli_read = |store: &mut Store, items| {
        let events = harness.run(declaring_for_cli_agent(
            with_commands(store.request(inputs(items, None))),
            &[],
        ));
        store.apply(&events);
        events
    };
    harness.clock.advance(secs(10));

    let checked = send_without_cli_read(
        &mut store,
        vec![read_snapshot(&first_read, "blk-1", LISTENING)],
    );
    let (_, _, checked_delay) = wait_read(&checked);
    let calls_after_check = model_calls_made(&harness);
    let prompt = send_without_cli_read(
        &mut store,
        vec![prompt_for(api::AgentType::Cli, "is it up?")],
    );
    let (read, _, prompt_delay) = wait_read(&prompt);
    let answered = send_without_cli_read(
        &mut store,
        vec![read_output_snapshot(&read, snapshot(LISTENING))],
    );
    let (read, _, _) = wait_read(&answered);
    let subagent_texts = texts(store.subtask());
    harness.clock.advance(secs(120));
    let read_on = send_without_cli_read(&mut store, vec![read_snapshot(&read, "blk-1", LISTENING)]);
    let (read, _, _) = wait_read(&read_on);
    let calls_before_the_end = model_calls_made(&harness);
    let ended = send_without_cli_read(&mut store, vec![read_finished(&read, "blk-1", "bye\n", 0)]);

    assert_eq!(checked_delay, Delay::OnCompletion(()));
    assert_eq!(calls_after_check, 1);
    assert_eq!(prompt_delay, AT_ONCE);
    assert_eq!(subagent_texts, ["It is up."]);
    assert_eq!(calls_before_the_end, 2);
    assert_eq!(closing_payload(&ended)["outcome"], "ended");
}

/// A conversation in which the client's resume told of the end of a command that the user held after
/// a hand-over: the read of the resume saw the end, the subtask closed, and the main model was
/// called. The hand-over's own result is still to come; its protocol id.
fn closed_ahead_of_the_hand_over(later: Vec<Canned>) -> (Harness, Store, String) {
    let (harness, mut store, hand_over_id) = handed_over(later);
    let resumed = resume_after_the_end(&harness, &mut store);
    let (read, _, _) = wait_read(&resumed);
    let closing = send(
        &harness,
        &mut store,
        vec![read_finished(&read, "blk-1", "done\n", 0)],
    );
    assert_eq!(closing_payload(&closing)["outcome"], "ended");
    (harness, store, hand_over_id)
}

/// The resume the client sends by itself when a command the user holds ends: its context names the
/// command, with when it ended.
#[allow(deprecated)]
fn resume_after_the_end(harness: &Harness, store: &mut Store) -> Vec<api::ResponseEvent> {
    let context = api::InputContext {
        executed_shell_commands: vec![api::ExecutedShellCommand {
            command: "npm run dev".to_owned(),
            output: "done\n".to_owned(),
            command_id: "blk-1".to_owned(),
            started_ts: Some(prost_types::Timestamp {
                seconds: 1_700_000_000,
                nanos: 0,
            }),
            finished_ts: Some(prost_types::Timestamp {
                seconds: 1_700_000_400,
                nanos: 0,
            }),
            ..Default::default()
        }],
        ..context("/repo", 1_700_000_400)
    };
    let events = harness.run(with_commands(store.request(resume_with(Some(context)))));
    store.apply(&events);
    events
}

/// The result of a call of a subtask that closed before it came says nothing the main model has not
/// heard: it is stored nowhere and calls no model, alone or beside the user's next prompt.
#[test]
fn a_result_that_comes_after_its_subtask_closed_is_dropped() {
    for beside_a_prompt in [false, true] {
        let (harness, mut store, hand_over_id) =
            closed_ahead_of_the_hand_over(vec![answer(&["All done."]), answer(&["Running them."])]);
        let mut items = vec![hand_over_finished(&hand_over_id, "done\n")];
        if beside_a_prompt {
            items.push(prompt_for(api::AgentType::Primary, "now run the tests"));
        }

        let late = send(&harness, &mut store, items);

        let (written, calls): (&[&str], _) = if beside_a_prompt {
            (&["root: query now run the tests", "root: output"], 4)
        } else {
            (&[], 3)
        };
        assert_eq!(writes(&late, &store.root().id), written);
        assert_eq!(model_calls_made(&harness), calls);
        assert!(is_done(&late));
    }
}

/// When the request that closed the subtask failed, the main model has yet to answer the end, and
/// the late result has it do so.
#[test]
fn a_result_after_a_close_the_main_model_never_answered_calls_it() {
    let (harness, mut store, hand_over_id) =
        closed_ahead_of_the_hand_over(vec![Canned::status(401, "{}"), answer(&["All done."])]);

    let late = send(
        &harness,
        &mut store,
        vec![hand_over_finished(&hand_over_id, "done\n")],
    );

    assert_eq!(writes(&late, &store.root().id), ["root: output"]);
    assert_eq!(texts(store.root()).last().unwrap(), "All done.");
}

/// The hand-over's result can close the subtask before the client's own resume tells of the same
/// end. The main model answers the end once, however the closing request came out.
#[test]
fn a_resume_that_tells_of_an_end_the_main_model_answered_calls_no_model() {
    for (closing_call, calls_after_the_resume) in
        [(answer(&["All done."]), 3), (Canned::status(401, "{}"), 4)]
    {
        let (harness, mut store, hand_over_id) =
            handed_over(vec![closing_call, answer(&["It ended."])]);
        let closing = send(
            &harness,
            &mut store,
            vec![hand_over_finished(&hand_over_id, "done\n")],
        );
        assert_eq!(closing_payload(&closing)["outcome"], "ended");
        assert_eq!(model_calls_made(&harness), 3);

        let resumed = resume_after_the_end(&harness, &mut store);

        assert_eq!(model_calls_made(&harness), calls_after_the_resume);
        assert!(is_done(&resumed));
    }
}

/// The main model answered the end by running another command, which still waits for the user's
/// approval. Late news of the first command cancels nothing.
#[test]
fn late_news_of_a_closed_subtask_leaves_the_main_model_s_next_call_out() {
    let next = || {
        calling(
            &[(
                "call_d",
                "run_shell_command",
                r#"{"command": "ls", "expected_duration_seconds": 1}"#,
            )],
            "tool_calls",
        )
    };
    let (harness, mut store, hand_over_id) = closed_ahead_of_the_hand_over(vec![next()]);

    let resumed = resume_after_the_end(&harness, &mut store);
    let late = send(
        &harness,
        &mut store,
        vec![hand_over_finished(&hand_over_id, "done\n")],
    );

    assert_eq!(shape(&resumed), ["init", "finished"]);
    assert_eq!(shape(&late), ["init", "finished"]);
    assert_eq!(model_calls_made(&harness), 3);
}
