//! Context usage and compaction: what each stream reports of the context window, and how a summary
//! replaces the history before it in the main model's input.

use api::message::summarization::SummaryType;
use api::response_event::stream_finished::ConversationUsageMetadata;

use super::*;
use crate::server_data::InputUsage;

const SUMMARY: &str = "The user said hello and asked about the repository.";

/// A text answer whose endpoint reports `prompt_tokens` input tokens.
fn answer_using(reply: &str, prompt_tokens: u64) -> Canned {
    Canned::sse(&[text(reply), finish("stop"), usage(prompt_tokens, 5)])
}

/// A text answer without any usage.
fn answer_without_usage(reply: &str) -> Canned {
    Canned::sse(&[text(reply), finish("stop")])
}

fn summary_answer() -> Canned {
    answer(&["The user said hello ", "and asked about the repository."])
}

fn summarize_input(instructions: &str) -> api::request::Input {
    api::request::Input {
        context: None,
        r#type: Some(InputType::SummarizeConversation(
            api::request::input::SummarizeConversation {
                prompt: instructions.to_owned(),
            },
        )),
    }
}

fn later_query(query: &str) -> api::request::Input {
    query_input(query, Some(context("/repo", 1_700_000_100)))
}

/// What the stream reported of the conversation as it finished.
fn reported(events: &[api::ResponseEvent]) -> &ConversationUsageMetadata {
    finished(events)
        .conversation_usage_metadata
        .as_ref()
        .expect("every finish reports the conversation's usage")
}

fn share(tokens: u64) -> f32 {
    (tokens as f64 / f64::from(endpoint::DEFAULT_CONTEXT_WINDOW_TOKENS)) as f32
}

/// The usage record on each message of `task` that holds one, in order.
fn records(task: &api::Task) -> Vec<InputUsage> {
    task.messages
        .iter()
        .filter_map(|message| ServerData::read(&message.server_message_data).usage)
        .collect()
}

/// One line per message of `task`.
fn lines(task: &api::Task) -> Vec<String> {
    task.messages
        .iter()
        .map(|message| match &message.message {
            Some(Kind::UserQuery(query)) => format!("query:{}", query.query),
            Some(Kind::AgentOutput(output)) => format!("output:{}", output.text),
            Some(Kind::AgentReasoning(_)) => "reasoning".to_owned(),
            Some(Kind::ToolCall(_)) => "call".to_owned(),
            Some(Kind::ToolCallResult(_)) => "result".to_owned(),
            Some(Kind::Summarization(api::message::Summarization {
                finished_duration,
                summary_type: Some(SummaryType::ConversationSummary(summary)),
            })) => format!(
                "summary:{}:{}",
                summary.summary,
                if finished_duration.is_some() {
                    "finished"
                } else {
                    "unfinished"
                }
            ),
            other => format!("{other:?}"),
        })
        .collect()
}

fn content(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

/// A conversation whose first turn was answered with "Hello", its call reporting `prompt_tokens`.
fn greeted(harness: &Harness) -> Store {
    let mut store = Store::default();
    store.apply(&harness.run(first_request("say hello")));
    store
}

/// Makes the latest record in `store` say that its call took `tokens` input tokens, with an
/// estimate no later input exceeds, so the projection of the next call is exactly `tokens`.
fn record_exactly(store: &mut Store, tokens: u64) {
    let message = store.tasks[0]
        .messages
        .iter_mut()
        .rev()
        .find(|message| {
            ServerData::read(&message.server_message_data)
                .usage
                .is_some()
        })
        .expect("a call was recorded");
    let mut data = ServerData::read(&message.server_message_data);
    data.usage = Some(InputUsage {
        tokens,
        estimated: false,
        estimate: u64::MAX,
    });
    message.server_message_data = data.encode();
}

#[test]
fn every_finish_reports_the_share_of_the_window_the_latest_main_call_took() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        answer_using("Again", 128_000),
    ]);
    let mut store = Store::default();

    let first = harness.run(first_request("say hello"));
    store.apply(&first);
    assert_eq!(reported(&first).context_window_usage, 0.25);
    assert!(!reported(&first).summarized);
    let second = harness.run(store.request(later_query("again")));
    store.apply(&second);

    assert_eq!(reported(&second).context_window_usage, 0.5);
    let recorded: Vec<_> = records(store.root())
        .into_iter()
        .map(|record| (record.tokens, record.estimated))
        .collect();
    assert_eq!(recorded, [(64_000, false), (128_000, false)]);
    assert_eq!(
        lines(store.root()),
        [
            "query:say hello",
            "output:Hello",
            "query:again",
            "output:Again"
        ]
    );
}

#[test]
fn a_round_of_only_calls_records_its_input_on_its_first_call() {
    let harness = Harness::new(vec![Canned::sse(&[
        call_pieces(&[(Some(0), Some("call_a"), Some("read_files"), Some(READ_ARGS))]),
        finish("tool_calls"),
        usage(32_000, 5),
    ])]);

    let events = harness.run(with_read_files(first_request("read")));

    assert_eq!(reported(&events).context_window_usage, 0.125);
    let mut store = Store::default();
    store.apply(&events);
    assert_eq!(lines(store.root()), ["query:read", "call"]);
    assert_eq!(records(store.root())[0].tokens, 32_000);
}

#[test]
fn without_reported_usage_the_input_is_estimated_from_its_characters() {
    // Two queries 4,000 ASCII characters apart are estimated 1,000 tokens apart.
    let estimated = |query: &str| {
        let harness = Harness::new(vec![answer_without_usage("Hello")]);
        let events = harness.run(first_request(query));
        let mut store = Store::default();
        store.apply(&events);
        let [record] = records(store.root())[..] else {
            panic!("one record");
        };
        assert!(record.estimated);
        assert_eq!(record.tokens, record.estimate);
        assert_eq!(reported(&events).context_window_usage, share(record.tokens));
        record.tokens
    };

    let short = estimated("abcd");
    let long = estimated(&"abcd".repeat(1_001));

    assert_eq!(long - short, 1_000);
}

#[test]
fn a_stream_that_calls_no_model_reports_what_the_history_holds() {
    let harness = Harness::new(vec![answer_using("Hello", 64_000)]);
    let store = greeted(&harness);

    let unsupported = harness.run(store.request(code_review_input()));
    let refused = collect(refuse(
        store.request(later_query("again")),
        ResolveError::NoEndpointConfigured,
        harness.env(),
    ));
    let nothing_to_compact = harness.run(request(vec![], "", summarize_input("")));

    assert_eq!(reported(&unsupported).context_window_usage, 0.25);
    assert_eq!(reported(&refused).context_window_usage, 0.25);
    assert_eq!(card(&nothing_to_compact).code, "nothing_to_compact");
    assert_eq!(reported(&nothing_to_compact).context_window_usage, 0.0);
    assert_eq!(harness.transport.requests().len(), 1);
}

/// The client asks for the usage of a history no stream has reported, such as a rewound one: it is
/// what a stream that calls no model reports of the same history.
#[test]
fn the_usage_of_a_history_is_what_a_stream_reports_of_it() {
    let harness = Harness::new(vec![answer_using("Hello", 64_000), summary_answer()]);
    let greeted = greeted(&harness);
    let mut unrecorded = greeted.restored();
    for message in &mut unrecorded.tasks[0].messages {
        message.server_message_data = String::new();
    }
    let mut compacted = greeted.restored();
    compacted.apply(&harness.run(compacted.request(summarize_input(""))));
    let left = records(compacted.root()).last().unwrap().tokens;
    assert!(left < 64_000);

    for (case, store, share_and_summarized) in [
        ("no usage recorded", unrecorded, (0.0, false)),
        ("a turn", greeted, (0.25, false)),
        ("a compaction", compacted, (share(left), true)),
    ] {
        let usage = conversation_usage(
            &store.root().messages,
            endpoint::DEFAULT_CONTEXT_WINDOW_TOKENS,
        );
        assert_eq!(
            (usage.context_window_usage, usage.summarized),
            share_and_summarized,
            "{case}"
        );
        let events = harness.run(store.request(code_review_input()));
        assert_eq!(&usage, reported(&events), "{case}");
    }
}

/// The first turn ran a command that is still running, and the main call that sent it took
/// 240,000 input tokens, past 90% of the window.
fn command_running_past_the_threshold(later: Vec<Canned>) -> (Harness, Store, String) {
    let mut canned = vec![Canned::sse(&[
        call_pieces(&[(
            Some(0),
            Some("call_c"),
            Some("run_shell_command"),
            Some(RUN_ARGS),
        )]),
        finish("tool_calls"),
        usage(240_000, 5),
    ])];
    canned.extend(later);
    let harness = Harness::new(canned);
    let (store, run_id) = command_started(&harness);
    (harness, store, run_id)
}

#[test]
fn nothing_compacts_while_a_subtask_is_open_and_its_subagent_calls_do_not_count() {
    let (harness, mut store, run_id) = command_running_past_the_threshold(vec![Canned::sse(&[
        text("Still starting."),
        finish("stop"),
        usage(250_000, 5),
    ])]);
    let running = share(240_000);

    let opened = send(
        &harness,
        &mut store,
        vec![command_snapshot(&run_id, "npm run dev", "blk-1")],
    );
    let (read, _, _) = wait_read(&opened);
    harness.clock.advance(secs(300));
    let handed_over = send(
        &harness,
        &mut store,
        vec![read_snapshot(
            &read,
            "blk-1",
            "listening on 3000\n<|cursor|>",
        )],
    );
    let compact = harness.run(with_commands(store.request(summarize_input(""))));

    assert_eq!(reported(&opened).context_window_usage, running);
    assert_eq!(reported(&handed_over).context_window_usage, running);
    assert_eq!(card(&compact).code, "compact_while_command_runs");
    assert_eq!(reported(&compact).context_window_usage, running);
    let bodies = harness.transport.bodies();
    assert_eq!(bodies.len(), 2, "the main call and the subagent's");
    assert!(
        !serde_json::to_string(&bodies)
            .unwrap()
            .contains("Summarize the conversation so far")
    );
}

#[test]
fn compact_streams_a_summary_from_the_previous_input_and_the_prompt_and_finishes() {
    let harness = Harness::new(vec![answer_using("Hello", 64_000), summary_answer()]);
    let mut store = Store::default();
    store.apply(&harness.run(with_read_files(first_request("say hello"))));

    let events = harness.run(with_read_files(store.request(summarize_input(""))));
    store.apply(&events);

    assert!(is_done(&events));
    assert_eq!(
        shape(&events),
        [
            "init",
            "begin",
            "add_messages",
            "append",
            "append",
            "update_message",
            "commit",
            "finished"
        ]
    );
    let added = added_messages(&events);
    assert!(
        matches!(&added[0].message, Some(Kind::Summarization(summary))
            if summary.finished_duration.is_none()),
        "the summary opens unfinished: {:?}",
        added[0]
    );
    assert_eq!(
        lines(store.root()),
        [
            "query:say hello".to_owned(),
            "output:Hello".to_owned(),
            format!("summary:{SUMMARY}:finished"),
        ]
    );
    let Some(Kind::Summarization(api::message::Summarization {
        summary_type: Some(SummaryType::ConversationSummary(summary)),
        ..
    })) = &store.root().messages[2].message
    else {
        unreachable!()
    };
    assert_eq!(
        summary.token_count, 7,
        "the compaction call's output tokens"
    );
    let compaction = chat_messages_sent(&harness, 1);
    let previous = chat_messages_sent(&harness, 0);
    assert_eq!(compaction[..previous.len()], previous[..]);
    assert_eq!(
        compaction[previous.len()..],
        [
            json!({ "role": "assistant", "content": "Hello" }),
            json!({ "role": "user", "content": prompt::compaction_prompt("") }),
        ]
    );
    assert!(
        content(compaction.last().unwrap())
            .starts_with("Summarize the conversation so far. The summary will stand in")
    );
    assert_eq!(
        harness.transport.bodies()[1]["tools"],
        harness.transport.bodies()[0]["tools"],
        "the tools stay, so the prefix is shared"
    );
    let reported = reported(&events);
    assert!(reported.summarized);
    let [_, after] = records(store.root())[..] else {
        panic!("the answer and the summary are recorded");
    };
    assert!(after.estimated);
    assert!(after.tokens < 64_000);
    assert_eq!(reported.context_window_usage, share(after.tokens));
    assert_eq!(harness.transport.bodies().len(), 2);
}

#[test]
fn compact_with_instructions_asks_for_them_in_particular() {
    let harness = Harness::new(vec![answer_using("Hello", 64_000), summary_answer()]);
    let store = greeted(&harness);

    harness.run(store.request(summarize_input("  keep the file names  ")));

    let compaction = chat_messages_sent(&harness, 1);
    assert_eq!(
        content(compaction.last().unwrap()),
        format!(
            "{}\n\nThe user asked for this in particular: keep the file names",
            prompt::compaction_prompt("")
        )
    );
}

#[test]
fn after_a_compaction_the_input_starts_from_the_summary_and_a_restore_rebuilds_it() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        summary_answer(),
        answer_using("It is a Rust crate.", 3_000),
        answer_using("Yes.", 3_100),
        answer_using("Yes.", 3_200),
        answer_using("Yes.", 3_200),
    ]);
    let mut store = greeted(&harness);
    store.apply(&harness.run(store.request(summarize_input(""))));

    let next = harness.run(store.request(later_query("what is in /repo?")));
    store.apply(&next);
    store.apply(&harness.run(store.request(later_query("sure?"))));
    harness.run(store.request(later_query("again")));
    harness.run(store.restored().request(later_query("again")));

    let after = chat_messages_sent(&harness, 2);
    assert_eq!(after.len(), 2, "{after:#?}");
    assert_eq!(after[0]["role"], "system");
    let first_user = content(&after[1]);
    assert!(
        first_user.starts_with(
            "Summary of the earlier conversation\n\nThe messages before this point were replaced \
             by the summary below. The user still sees the whole conversation, so do not mention \
             that it was summarized.\n\nThe user said hello and asked about the repository.\n\n\
             Context about my environment"
        ),
        "{first_user}"
    );
    assert!(first_user.contains("Working directory: /repo"));
    assert!(first_user.ends_with("what is in /repo?"));
    assert!(!first_user.contains("say hello"));
    let later = chat_messages_sent(&harness, 3);
    assert_extends(&after, &later);
    assert_extends(&later, &chat_messages_sent(&harness, 4));
    assert_eq!(
        chat_messages_sent(&harness, 5),
        chat_messages_sent(&harness, 4),
        "a restore rebuilds it"
    );
    assert_eq!(reported(&next).context_window_usage, share(3_000));
}

#[test]
fn a_tool_call_in_the_compaction_answer_is_neither_run_nor_stored() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        Canned::sse(&[
            text(SUMMARY),
            call_pieces(&[(Some(0), Some("call_r"), Some("read_files"), Some(READ_ARGS))]),
            finish("tool_calls"),
        ]),
    ]);
    let mut store = greeted(&harness);

    let events = harness.run(with_read_files(store.request(summarize_input(""))));
    store.apply(&events);

    assert!(is_done(&events));
    assert!(added_calls(&events).is_empty());
    assert_eq!(
        lines(store.root())[2..],
        [format!("summary:{SUMMARY}:finished")]
    );
}

#[test]
fn a_compaction_that_fails_takes_its_summary_back_and_its_card_offers_no_retry() {
    let cases = [
        (
            "an error after output",
            Canned::sse(&[
                text("The user said"),
                json!({ "error": { "message": "upstream said no" } }),
            ]),
            "stream_error",
        ),
        (
            "an answer without text",
            Canned::sse(&[reasoning("reasoning_content", "hmm"), finish("stop")]),
            "no_summary",
        ),
    ];
    for (case, failing, code) in cases {
        let harness = Harness::new(vec![answer_using("Hello", 64_000), failing]);
        let mut store = greeted(&harness);

        let events = harness.run(store.request(summarize_input("")));
        store.apply(&events);

        let card = card(&events);
        assert_eq!(card.code, code, "{case}");
        assert!(action_names(card).is_empty(), "{case}");
        assert_eq!(
            lines(store.root()),
            ["query:say hello", "output:Hello"],
            "{case}"
        );
        assert_eq!(
            transaction_actions(&events),
            ["begin", "rollback"],
            "{case}"
        );
        assert!(!reported(&events).summarized, "{case}");
        assert_eq!(reported(&events).context_window_usage, 0.25, "{case}");
    }
}

/// Leaves what a Stop in the middle of a summary leaves in the root task.
fn leave_unfinished_summary(store: &mut Store) {
    let task_id = store.root().id.clone();
    store.tasks[0].messages.push(api::Message {
        id: "sum-1".to_owned(),
        task_id,
        request_id: "req-stopped".to_owned(),
        message: Some(Kind::Summarization(api::message::Summarization {
            finished_duration: None,
            summary_type: Some(SummaryType::ConversationSummary(
                api::message::summarization::ConversationSummary {
                    summary: "The user said".to_owned(),
                    token_count: 0,
                },
            )),
        })),
        ..Default::default()
    });
}

#[test]
fn an_unfinished_summary_is_no_compaction_point() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        answer_using("Again", 64_100),
    ]);
    let mut store = greeted(&harness);
    leave_unfinished_summary(&mut store);

    let events = harness.run(store.request(later_query("again")));

    let sent = chat_messages_sent(&harness, 1);
    assert_extends(&chat_messages_sent(&harness, 0), &sent);
    assert!(!serde_json::to_string(&sent).unwrap().contains("Summary of"));
    assert!(!reported(&events).summarized);
}

#[test]
fn a_call_projected_to_reach_the_threshold_compacts_first_and_the_new_prompt_stays_whole() {
    let harness = Harness::new(vec![
        answer_using("Hello", 230_400),
        summary_answer(),
        answer_using("It is a Rust crate.", 3_000),
    ]);
    let mut store = greeted(&harness);

    let events = harness.run(store.request(later_query("what is in /repo?")));
    store.apply(&events);

    assert!(is_done(&events));
    let compaction = chat_messages_sent(&harness, 1);
    assert_extends(&chat_messages_sent(&harness, 0), &compaction);
    assert_eq!(
        compaction[2],
        json!({ "role": "assistant", "content": "Hello" })
    );
    assert_eq!(content(&compaction[3]), prompt::compaction_prompt(""));
    let answered = chat_messages_sent(&harness, 2);
    assert_eq!(answered.len(), 2);
    assert!(content(&answered[1]).starts_with("Summary of the earlier conversation"));
    assert!(content(&answered[1]).ends_with("what is in /repo?"));
    assert_eq!(
        lines(store.root()),
        [
            "query:say hello".to_owned(),
            "output:Hello".to_owned(),
            "query:what is in /repo?".to_owned(),
            format!("summary:{SUMMARY}:finished"),
            "output:It is a Rust crate.".to_owned(),
        ]
    );
    assert!(reported(&events).summarized);
    assert_eq!(reported(&events).context_window_usage, share(3_000));
}

#[test]
fn a_compaction_after_tool_results_lands_after_them() {
    let harness = Harness::new(vec![
        Canned::sse(&[
            text("Let me look."),
            call_pieces(&[(Some(0), Some("call_a"), Some("read_files"), Some(READ_ARGS))]),
            finish("tool_calls"),
            usage(240_000, 5),
        ]),
        summary_answer(),
        answer_using("It holds a.rs.", 3_000),
    ]);
    let mut store = Store::default();
    let first = harness.run(with_read_files(first_request("what is in a.rs?")));
    store.apply(&first);
    let call = added_calls(&first)[0].0.tool_call_id.clone();

    let events = harness.run(with_read_files(store.request(inputs(
        vec![read_files_result(
            &call,
            &[("/repo/a.rs", "fn main() {}\n")],
        )],
        None,
    ))));
    store.apply(&events);

    assert_eq!(
        lines(store.root()),
        [
            "query:what is in a.rs?".to_owned(),
            "output:Let me look.".to_owned(),
            "call".to_owned(),
            "result".to_owned(),
            format!("summary:{SUMMARY}:finished"),
            "output:It holds a.rs.".to_owned(),
        ]
    );
    let compaction = chat_messages_sent(&harness, 1);
    let roles: Vec<_> = compaction.iter().map(|message| &message["role"]).collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
    let answered = chat_messages_sent(&harness, 2);
    assert_eq!(answered.len(), 2, "{answered:#?}");
    assert!(content(&answered[1]).starts_with("Summary of the earlier conversation"));
}

#[test]
fn the_threshold_is_the_users_count_or_ninety_percent_of_the_window_whichever_is_lower() {
    // (window limit in the request, the user's count, the recorded input, whether it compacts)
    let cases = [
        (0, None, 230_399, false),
        (0, None, 230_400, true),
        (0, Some(100_000), 99_999, false),
        (0, Some(100_000), 100_000, true),
        (0, Some(300_000), 230_399, false),
        (0, Some(300_000), 230_400, true),
        (64_000, None, 57_599, false),
        (64_000, None, 57_600, true),
    ];
    for (window, user_count, recorded, compacts) in cases {
        let mut harness = Harness::new(vec![
            answer_using("Hello", 1_000),
            summary_answer(),
            answer_using("Done.", 1_000),
        ]);
        harness.auto_compact_tokens = user_count;
        let mut store = greeted(&harness);
        record_exactly(&mut store, recorded);
        let mut request = store.request(later_query("next"));
        request
            .settings
            .as_mut()
            .unwrap()
            .model_config
            .as_mut()
            .unwrap()
            .base_model_context_window_limit = window;

        let events = harness.run(request);

        let case = format!("{window} {user_count:?} {recorded}");
        assert!(is_done(&events), "{case}");
        assert_eq!(reported(&events).summarized, compacts, "{case}");
        assert_eq!(
            harness.transport.requests().len(),
            if compacts { 3 } else { 2 },
            "{case}"
        );
    }
}

#[test]
fn an_estimated_input_size_drives_the_threshold_when_the_endpoint_reports_none() {
    let compacts = |query_chars: usize| {
        let mut harness = Harness::new(vec![
            answer_without_usage("Hello"),
            summary_answer(),
            answer_without_usage("Done."),
        ]);
        let mut store = greeted(&harness);
        let first = records(store.root())[0];
        harness.auto_compact_tokens = Some(u32::try_from(first.tokens + 5_000).unwrap());
        let events = harness.run(store.request(later_query(&"x".repeat(query_chars))));
        store.apply(&events);
        reported(&events).summarized
    };

    assert!(!compacts(4 * 4_000));
    assert!(compacts(4 * 6_000));
}

#[test]
fn an_overflow_compacts_and_calls_the_model_once_more() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        Canned::status(400, OVERFLOW),
        summary_answer(),
        answer_using("It is a Rust crate.", 3_000),
    ]);
    let mut store = greeted(&harness);

    let events = harness.run(store.request(later_query("what is in /repo?")));
    store.apply(&events);

    assert!(is_done(&events));
    assert_eq!(
        lines(store.root())[2..],
        [
            "query:what is in /repo?".to_owned(),
            format!("summary:{SUMMARY}:finished"),
            "output:It is a Rust crate.".to_owned(),
        ]
    );
    let refused = chat_messages_sent(&harness, 1);
    let compaction = chat_messages_sent(&harness, 2);
    assert!(
        !serde_json::to_string(&compaction)
            .unwrap()
            .contains("what is in /repo?")
    );
    let (asked, before) = compaction.split_last().unwrap();
    assert_eq!(before, &refused[..refused.len() - 1]);
    assert_eq!(content(asked), prompt::compaction_prompt(""));
    let retried = chat_messages_sent(&harness, 3);
    assert!(content(&retried[1]).ends_with("what is in /repo?"));
    assert!(reported(&events).summarized);
}

#[test]
fn a_second_overflow_ends_with_the_card() {
    let cases = [
        (
            "every compaction call is refused",
            vec![
                Canned::status(400, OVERFLOW),
                Canned::status(400, OVERFLOW),
                Canned::status(400, OVERFLOW),
            ],
            false,
        ),
        (
            "the call after the compaction is refused",
            vec![
                Canned::status(400, OVERFLOW),
                summary_answer(),
                Canned::status(400, OVERFLOW),
            ],
            true,
        ),
        (
            "the call after an automatic compaction is refused",
            vec![summary_answer(), Canned::status(400, OVERFLOW)],
            true,
        ),
    ];
    for (case, later, summarized) in cases {
        let calls = later.len() + 1;
        let first_tokens = if case.contains("automatic") {
            240_000
        } else {
            64_000
        };
        let mut canned = vec![answer_using("Hello", first_tokens)];
        canned.extend(later);
        let harness = Harness::new(canned);
        let mut store = greeted(&harness);

        let events = harness.run(store.request(later_query("again")));
        store.apply(&events);

        let card = card(&events);
        assert_eq!(card.code, "context_overflow", "{case}");
        assert!(action_names(card).is_empty(), "{case}");
        assert_eq!(harness.transport.requests().len(), calls, "{case}");
        assert_eq!(reported(&events).summarized, summarized, "{case}");
        assert_eq!(
            lines(store.root())
                .iter()
                .any(|line| line.starts_with("summary:")),
            summarized,
            "{case}"
        );
    }
}

/// The size of each file the long task reads, in bytes.
const PAGE: usize = 20_000;
const A_ARGS: &str = r#"{"files": [{"path": "/repo/a.rs"}]}"#;
const B_ARGS: &str = r#"{"files": [{"path": "/repo/b.rs"}]}"#;

/// A file of [`PAGE`] bytes, each line `letter` repeated.
fn page(letter: char) -> String {
    format!("{}\n", letter.to_string().repeat(99)).repeat(PAGE / 100)
}

/// The request that returns the file at `path`, a page of `letter`, for the last call in `store`.
fn read_returned(store: &Store, path: &str, letter: char) -> api::Request {
    let contents = page(letter);
    with_read_files(store.request(inputs(
        vec![read_files_result(
            &last_call(store),
            &[(path, contents.as_str())],
        )],
        None,
    )))
}

/// The protocol id of the last call in the root task.
fn last_call(store: &Store) -> String {
    store
        .root()
        .messages
        .iter()
        .rev()
        .find_map(|message| match &message.message {
            Some(Kind::ToolCall(call)) => Some(call.tool_call_id.clone()),
            _ => None,
        })
        .expect("the root holds a call")
}

/// A long task half done: the model read a.rs, whose contents take a page, and then asked for
/// b.rs, which the client has yet to return. The responses after those two rounds are `later`.
fn long_task(later: Vec<Canned>) -> (Harness, Store) {
    let mut canned = vec![
        read_files_round("call_a", "Let me look.", A_ARGS),
        read_files_round("call_b", "Now b.rs.", B_ARGS),
    ];
    canned.extend(later);
    let harness = Harness::new(canned);
    let mut store = Store::default();
    store.apply(&harness.run(with_read_files(first_request("compare a.rs and b.rs"))));
    store.apply(&harness.run(read_returned(&store, "/repo/a.rs", 'a')));
    (harness, store)
}

/// Refuses every later request whose body is more than `margin` bytes longer than that of the last
/// call made so far: an endpoint whose context that call nearly filled.
fn refuse_beyond_last_call(harness: &Harness, margin: usize) {
    let last = harness.transport.requests().last().unwrap().body.len();
    harness.transport.refuse_over(last + margin);
}

/// The long task once b.rs came back, a page long, to an endpoint whose context the call that asked
/// for it nearly filled: the compaction of the whole history was refused, the one of what that call
/// held was answered, and the model then answered "Both are read.". The responses after that are
/// `later`.
fn narrowly_compacted(later: Vec<Canned>) -> (Harness, Store) {
    let mut canned = vec![summary_answer(), answer_using("Both are read.", 9_000)];
    canned.extend(later);
    let (harness, mut store) = long_task(canned);
    refuse_beyond_last_call(&harness, PAGE / 2);
    let events = harness.run(read_returned(&store, "/repo/b.rs", 'b'));
    assert!(is_done(&events));
    store.apply(&events);
    (harness, store)
}

/// `narrower` is `last_answered` and then the compaction prompt.
fn assert_asks_after(last_answered: &[Value], narrower: &[Value]) {
    assert_eq!(narrower[..last_answered.len()], last_answered[..]);
    assert_eq!(
        narrower[last_answered.len()..],
        [json!({ "role": "user", "content": prompt::compaction_prompt("") })]
    );
}

/// The roles of `messages`, in order.
fn roles(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect()
}

#[test]
fn a_compaction_refused_as_too_long_is_made_again_on_what_the_last_answered_call_held() {
    let (harness, mut store) = long_task(vec![
        summary_answer(),
        answer_using("Both are read.", 9_000),
    ]);
    refuse_beyond_last_call(&harness, PAGE / 2);

    let events = harness.run(read_returned(&store, "/repo/b.rs", 'b'));
    store.apply(&events);

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(
        harness.transport.requests().len(),
        6,
        "the call, the compaction of the whole, the narrower one, the call again"
    );
    assert_asks_after(
        &chat_messages_sent(&harness, 1),
        &chat_messages_sent(&harness, 4),
    );
    assert_eq!(
        harness.transport.bodies()[4]["tools"],
        harness.transport.bodies()[1]["tools"]
    );
    let answered = chat_messages_sent(&harness, 5);
    assert_eq!(
        roles(&answered),
        ["system", "user", "assistant", "tool"],
        "{answered:#?}"
    );
    assert!(content(&answered[1]).starts_with("Summary of the earlier conversation"));
    assert!(content(&answered[1]).contains(SUMMARY));
    assert_eq!(content(&answered[2]), "Now b.rs.");
    assert_eq!(answered[2]["tool_calls"][0]["id"], "call_b");
    assert_eq!(answered[3]["tool_call_id"], "call_b");
    assert!(content(&answered[3]).contains(&"b".repeat(99)));
    assert!(
        !serde_json::to_string(&answered)
            .unwrap()
            .contains(&"a".repeat(99))
    );
    assert_eq!(
        lines(store.root()),
        [
            "query:compare a.rs and b.rs".to_owned(),
            "output:Let me look.".to_owned(),
            "call".to_owned(),
            "result".to_owned(),
            "output:Now b.rs.".to_owned(),
            "call".to_owned(),
            "result".to_owned(),
            format!("summary:{SUMMARY}:finished"),
            "output:Both are read.".to_owned(),
        ]
    );
    assert!(reported(&events).summarized);
    assert_eq!(reported(&events).context_window_usage, share(9_000));
}

#[test]
fn a_compaction_before_the_call_that_is_refused_as_too_long_is_made_again_on_less() {
    let (mut harness, mut store) = long_task(vec![
        summary_answer(),
        answer_using("Both are read.", 9_000),
    ]);
    refuse_beyond_last_call(&harness, PAGE / 2);
    harness.auto_compact_tokens = Some(4_000);

    let events = harness.run(read_returned(&store, "/repo/b.rs", 'b'));
    store.apply(&events);

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(
        harness.transport.requests().len(),
        5,
        "the compaction of the whole, the narrower one, the call"
    );
    assert_asks_after(
        &chat_messages_sent(&harness, 1),
        &chat_messages_sent(&harness, 3),
    );
    let answered = chat_messages_sent(&harness, 4);
    assert_eq!(roles(&answered), ["system", "user", "assistant", "tool"]);
    assert!(content(&answered[1]).contains(SUMMARY));
    assert_eq!(answered[3]["tool_call_id"], "call_b");
    assert_eq!(
        lines(store.root())[4..],
        [
            "output:Now b.rs.".to_owned(),
            "call".to_owned(),
            "result".to_owned(),
            format!("summary:{SUMMARY}:finished"),
            "output:Both are read.".to_owned(),
        ]
    );
}

#[test]
fn compact_on_a_conversation_over_the_context_keeps_the_last_answer_after_the_summary() {
    let printed = page('c');
    let harness = Harness::new(vec![
        answer_using("Hello", 1_000),
        answer_using(&printed, 6_000),
        summary_answer(),
        answer_using("It printed c.rs.", 6_100),
    ]);
    let mut store = greeted(&harness);
    store.apply(&harness.run(store.request(later_query("print c.rs"))));
    refuse_beyond_last_call(&harness, PAGE / 2);

    let events = harness.run(store.request(summarize_input("")));
    store.apply(&events);
    harness.transport.refuse_over(usize::MAX);
    harness.run(store.request(later_query("what did it print?")));

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(
        harness.transport.requests().len(),
        5,
        "the compaction of the whole, the narrower one, the next call"
    );
    let last_answered = chat_messages_sent(&harness, 1);
    let narrower = chat_messages_sent(&harness, 3);
    let (asked, settled) = narrower.split_last().unwrap();
    let (query, before) = last_answered.split_last().unwrap();
    assert_eq!(settled, before);
    assert!(content(asked).starts_with(content(query)));
    assert!(content(asked).ends_with(&prompt::compaction_prompt("")));
    assert_eq!(
        lines(store.root()),
        [
            "query:say hello".to_owned(),
            "output:Hello".to_owned(),
            "query:print c.rs".to_owned(),
            format!("output:{printed}"),
            format!("summary:{SUMMARY}:finished"),
        ]
    );
    let after = *records(store.root()).last().unwrap();
    assert!(after.estimated);
    assert!(
        after.tokens > (PAGE / 4) as u64,
        "the answer that stays after the summary counts: {after:?}"
    );
    assert!(reported(&events).summarized);
    assert_eq!(reported(&events).context_window_usage, share(after.tokens));
    let next = chat_messages_sent(&harness, 4);
    assert_eq!(roles(&next), ["system", "user", "assistant", "user"]);
    assert!(content(&next[1]).starts_with("Summary of the earlier conversation"));
    assert!(!content(&next[1]).contains("print c.rs"));
    assert_eq!(content(&next[2]), printed);
    assert!(content(&next[3]).ends_with("what did it print?"));
}

#[test]
fn nothing_but_the_compaction_point_to_compact_ends_with_the_card() {
    let refused_twice = || [Canned::status(400, OVERFLOW), Canned::status(400, OVERFLOW)];

    let mut canned = vec![
        Canned::sse(&[
            call_pieces(&[(Some(0), Some("call_a"), Some("read_files"), Some(A_ARGS))]),
            finish("tool_calls"),
            usage(240_000, 5),
        ]),
        summary_answer(),
        read_files_round("call_b", "Now b.rs.", B_ARGS),
    ];
    canned.extend(refused_twice());
    let round_after_the_point = Harness::new(canned);
    let mut after_the_point = Store::default();
    after_the_point
        .apply(&round_after_the_point.run(with_read_files(first_request("compare a.rs and b.rs"))));
    after_the_point.apply(&round_after_the_point.run(read_returned(
        &after_the_point,
        "/repo/a.rs",
        'a',
    )));
    let b_returned = read_returned(&after_the_point, "/repo/b.rs", 'b');

    let mut canned = vec![
        answer_using("Hello", 64_000),
        Canned::status(400, OVERFLOW),
        summary_answer(),
        Canned::status(400, OVERFLOW),
    ];
    canned.extend(refused_twice());
    let nothing_answered = Harness::new(canned);
    let mut none_since = greeted(&nothing_answered);
    none_since.apply(&nothing_answered.run(none_since.request(later_query("what is in /repo?"))));
    let again = none_since.request(later_query("again"));

    let cases = [
        (
            "the last answered round follows the compaction point",
            round_after_the_point,
            after_the_point,
            b_returned,
            "result",
        ),
        (
            "no call was answered since the compaction point",
            nothing_answered,
            none_since,
            again,
            "query:again",
        ),
    ];
    for (case, harness, mut store, request, written_back) in cases {
        let before = lines(store.root());
        assert_eq!(
            before
                .iter()
                .filter(|line| line.starts_with("summary:"))
                .count(),
            1,
            "{case}"
        );
        let sent = harness.transport.requests().len();

        let events = harness.run(request);
        store.apply(&events);

        assert_eq!(card(&events).code, "context_overflow", "{case}");
        assert_eq!(
            harness.transport.requests().len(),
            sent + 2,
            "the call and the compaction of the whole: {case}"
        );
        assert_eq!(
            transaction_actions(&events),
            ["begin", "rollback"],
            "{case}"
        );
        assert_eq!(
            lines(store.root()),
            [before, vec![written_back.to_owned()]].concat(),
            "{case}"
        );
    }
}

#[test]
fn a_narrower_compaction_refused_as_well_ends_with_the_card_once() {
    let (harness, mut store) = long_task(Vec::new());
    // Less than the compaction prompt takes.
    refuse_beyond_last_call(&harness, 1_000);
    let before = lines(store.root());

    let events = harness.run(read_returned(&store, "/repo/b.rs", 'b'));
    store.apply(&events);

    let card = card(&events);
    assert_eq!(card.code, "context_overflow");
    assert!(action_names(card).is_empty());
    assert_eq!(
        harness.transport.requests().len(),
        5,
        "the call, the compaction of the whole, the narrower one"
    );
    assert_eq!(transaction_actions(&events), ["begin", "rollback"]);
    assert_eq!(
        lines(store.root()),
        [before, vec!["result".to_owned()]].concat()
    );
    assert!(!reported(&events).summarized);
}

#[test]
fn after_a_narrower_compaction_the_next_input_extends_it_and_a_restore_rebuilds_it() {
    let (harness, store) = narrowly_compacted(vec![
        answer_using("b.rs is longer.", 9_100),
        answer_using("b.rs is longer.", 9_100),
    ]);

    harness.run(with_read_files(
        store.request(later_query("which is longer?")),
    ));
    harness.run(with_read_files(
        store.restored().request(later_query("which is longer?")),
    ));

    let next = chat_messages_sent(&harness, 6);
    assert_extends(&chat_messages_sent(&harness, 5), &next);
    assert_eq!(
        next[4],
        json!({ "role": "assistant", "content": "Both are read." })
    );
    assert!(content(&next[5]).ends_with("which is longer?"));
    assert_eq!(
        chat_messages_sent(&harness, 7),
        next,
        "a restore rebuilds it"
    );
}

#[test]
fn a_later_compaction_covers_the_summary_and_what_followed_it() {
    const SECOND_SUMMARY: &str = "Both files were read, and b.rs is the longer.";
    let (harness, mut store) = narrowly_compacted(vec![
        answer_using("b.rs is longer.", 9_100),
        answer(&[SECOND_SUMMARY]),
        answer_using("You are welcome.", 100),
    ]);
    store.apply(&harness.run(with_read_files(
        store.request(later_query("which is longer?")),
    )));

    let compact = harness.run(with_read_files(store.request(summarize_input(""))));
    store.apply(&compact);
    harness.run(with_read_files(store.request(later_query("thanks"))));

    assert!(is_done(&compact));
    assert_eq!(harness.transport.requests().len(), 9);
    let compaction = serde_json::to_string(&chat_messages_sent(&harness, 7)).unwrap();
    assert!(compaction.contains(SUMMARY));
    assert!(compaction.contains(&"b".repeat(99)));
    assert!(compaction.contains("which is longer?"));
    let after = chat_messages_sent(&harness, 8);
    assert_eq!(roles(&after), ["system", "user"], "{after:#?}");
    assert!(content(&after[1]).contains(SECOND_SUMMARY));
    assert!(!content(&after[1]).contains(SUMMARY));
    assert!(!content(&after[1]).contains(&"b".repeat(99)));
    assert!(content(&after[1]).ends_with("thanks"));
}

const FOLLOW_UP: &str = "what is in the picture?";

fn text_of(messages: &[Value]) -> String {
    serde_json::to_string(messages).unwrap()
}

/// A question the user asks about a command of their own while it runs.
fn question(query: &str) -> UserInputKind {
    UserInputKind::CliAgentUserQuery(api::request::input::CliAgentUserQuery {
        user_query: Some(api::request::input::UserQuery {
            query: query.to_owned(),
            intended_agent: api::AgentType::Cli as i32,
            ..Default::default()
        }),
        running_command: Some(api::RunningShellCommand {
            command: "npm run dev".to_owned(),
            snapshot: Some(api::LongRunningShellCommandSnapshot {
                output: "listening on 3000".to_owned(),
                command_id: "blk-1".to_owned(),
                ..Default::default()
            }),
        }),
        run_shell_command_tool_call_id: String::new(),
    })
}

/// The first request of a conversation that opens with a [`question`].
fn first_question() -> api::Request {
    with_commands(request(
        vec![],
        "",
        inputs(vec![question("what is it doing?")], None),
    ))
}

/// The round in which the helper that answers a [`question`] looks at the command.
fn helper_looks() -> Canned {
    calling(
        &[("r1", "read_output", r#"{"wait_seconds": 30}"#)],
        "tool_calls",
    )
}

/// Returns the end of the command for the look the stream `asked` took at it, which the main model
/// then hears of.
fn command_ends(
    harness: &Harness,
    store: &mut Store,
    asked: &[api::ResponseEvent],
) -> Vec<api::ResponseEvent> {
    let look = added_calls(asked).last().unwrap().0.tool_call_id.clone();
    send(
        harness,
        store,
        vec![read_finished(&look, "blk-1", "stopped", 0)],
    )
}

/// Runs `request` up to where the endpoint stops answering, and has the user stop it there: the
/// client drops the stream and commits the transaction it finds open.
fn stop_when_it_hangs(harness: &Harness, store: &mut Store, mut request: api::Request) {
    // No time passes, so nothing times out.
    harness.clock.hold_sleeps();
    let endpoints = crate::endpoint::take_selected(&mut request).unwrap();
    let mut stream = Box::pin(run(request, endpoints, harness.env()));
    let mut events = drain_until_pending(&mut stream);
    if transaction_actions(&events).last() == Some(&"begin") {
        events.push(crate::events::action(Action::CommitTransaction(
            api::client_action::CommitTransaction {},
        )));
    }
    events.push(crate::events::finished(Finish::Done, Vec::new(), None));
    store.apply(&events);
}

#[test]
fn a_conversation_of_only_questions_about_a_command_is_compacted_like_any_other() {
    let cases = [
        ("the next call is projected to be too large", 240_000, None),
        (
            "the endpoint refuses the next call",
            64_000,
            Some(Canned::status(400, OVERFLOW)),
        ),
    ];
    for (case, tokens, refusal) in cases {
        let mut canned = vec![helper_looks(), answer_using("It stopped.", tokens)];
        canned.extend(refusal);
        canned.extend([summary_answer(), answer_using("You stopped it.", 3_000)]);
        let harness = Harness::new(canned);
        let mut store = Store::default();
        let asked = harness.run(first_question());
        store.apply(&asked);
        command_ends(&harness, &mut store, &asked);

        let events = harness.run(with_commands(store.request(later_query("why?"))));

        assert!(is_done(&events), "{case}: {:?}", finished(&events).reason);
        assert!(reported(&events).summarized, "{case}");
        let calls = harness.transport.requests().len();
        let compaction = text_of(&chat_messages_sent(&harness, calls - 2));
        assert!(compaction.contains("what is it doing?"), "{case}");
        assert!(!compaction.contains("why?"), "{case}");
        let answered = chat_messages_sent(&harness, calls - 1);
        assert!(content(&answered[1]).starts_with("Summary of"), "{case}");
        assert!(content(&answered[1]).ends_with("why?"), "{case}");
    }
}

/// The record says the helper has answered, so it asks nothing of the main model.
#[test]
fn a_question_the_helper_answered_is_summarized_though_the_main_model_never_spoke() {
    let harness = Harness::new(vec![
        answer(&["It serves on port 3000."]),
        Canned::status(400, OVERFLOW),
        summary_answer(),
        answer_using("Because of the port.", 3_000),
    ]);
    let mut store = Store::default();
    store.apply(&harness.run(first_question()));

    let events = send(
        &harness,
        &mut store,
        vec![prompt_for(api::AgentType::Primary, "why?")],
    );

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert!(text_of(&chat_messages_sent(&harness, 2)).contains("It serves on port 3000."));
    let answered = chat_messages_sent(&harness, 3);
    assert!(!text_of(&answered).contains("It serves on port 3000."));
    assert!(content(&answered[1]).ends_with("why?"));
}

/// The record asks the main model how the command turned out, so it waits for an answer as a prompt
/// does.
#[test]
fn a_question_whose_command_ended_stays_whole_after_the_summary() {
    let mut harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        helper_looks(),
        summary_answer(),
        answer_using("It stopped.", 3_000),
    ]);
    let mut store = Store::default();
    store.apply(&harness.run(with_commands(first_request("say hello"))));
    harness.auto_compact_tokens = Some(60_000);
    let asked = send(&harness, &mut store, vec![question("what is it doing?")]);

    let events = command_ends(&harness, &mut store, &asked);

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert!(!text_of(&chat_messages_sent(&harness, 2)).contains("what is it doing?"));
    let answered = chat_messages_sent(&harness, 3);
    assert!(content(&answered[1]).starts_with("Summary of the earlier conversation"));
    assert!(content(&answered[1]).contains("what is it doing?"));
    assert!(content(&answered[1]).ends_with("Tell me now, briefly."));
}

#[test]
fn an_unanswered_first_prompt_is_not_compacted_when_it_is_retried() {
    let cases = [
        (
            "past the user's count",
            Some(1),
            answer_using("Hello", 3_000),
            None,
        ),
        (
            "refused as too long",
            None,
            Canned::status(400, OVERFLOW),
            Some("context_overflow"),
        ),
    ];
    for (case, count, response, refused) in cases {
        let mut harness = Harness::new(vec![
            Canned::status(401, ""),
            response,
            summary_answer(),
            answer_using("Hello", 3_000),
        ]);
        harness.auto_compact_tokens = count;
        let mut store = Store::default();
        store.apply(&harness.run(first_request("say hello")));

        let events = harness.run(store.request(resume_input()));

        assert_eq!(harness.transport.requests().len(), 2, "{case}");
        assert_eq!(
            chat_messages_sent(&harness, 1),
            chat_messages_sent(&harness, 0),
            "{case}"
        );
        assert!(!reported(&events).summarized, "{case}");
        match refused {
            Some(code) => assert_eq!(card(&events).code, code, "{case}"),
            None => assert!(is_done(&events), "{case}"),
        }
    }
}

/// The follow-up failed before any output, so the model has yet to answer it, whether the user
/// presses Retry, types another prompt, or compacts the conversation first.
#[test]
fn a_prompt_that_was_never_answered_stays_whole_after_the_summary() {
    let cases = [
        ("retried", false, resume_input()),
        ("followed by another", false, later_query("try again")),
        ("after /compact", true, later_query("try again")),
    ];
    for (case, compact_first, input) in cases {
        let mut harness = Harness::new(vec![
            answer_using("Hello", 64_000),
            Canned::status(401, ""),
            summary_answer(),
            answer_using("A logo.", 3_000),
            answer_using("Yes.", 3_100),
            answer_using("Yes.", 3_100),
        ]);
        let mut store = greeted(&harness);
        store.apply(
            &harness.run(store.request(with_image(later_query(FOLLOW_UP), PNG_BASE64.as_bytes()))),
        );
        if compact_first {
            store.apply(&harness.run(store.request(summarize_input(""))));
        } else {
            harness.auto_compact_tokens = Some(60_000);
        }

        let events = harness.run(store.request(input));
        store.apply(&events);
        harness.auto_compact_tokens = None;
        harness.run(store.request(later_query("sure?")));
        harness.run(store.restored().request(later_query("sure?")));

        assert!(is_done(&events), "{case}: {:?}", finished(&events).reason);
        let compaction = chat_messages_sent(&harness, 2);
        assert_eq!(compaction[2]["content"], "Hello", "{case}");
        assert!(!text_of(&compaction).contains(FOLLOW_UP), "{case}");
        let answered = chat_messages_sent(&harness, 3);
        assert_eq!(roles(&answered), ["system", "user"], "{case}");
        assert!(text_of(&answered).contains(SUMMARY), "{case}");
        assert!(text_of(&answered).contains(FOLLOW_UP), "{case}");
        assert_eq!(image_urls(&answered).len(), 1, "{case}");
        let next = chat_messages_sent(&harness, 4);
        assert_eq!(next[..answered.len()], answered[..], "{case}");
        assert_eq!(chat_messages_sent(&harness, 5), next, "{case}");
    }
}

/// With nothing answered since the summary, only the prompts before the latest are left to
/// shorten, and only the endpoint's refusal makes that worth losing their words.
#[test]
fn prompts_nobody_answered_are_summarized_only_when_the_endpoint_refuses_them() {
    let failed_after_a_summary = |later: Vec<Canned>| {
        let mut canned = vec![
            answer_using("Hello", 64_000),
            summary_answer(),
            Canned::status(401, ""),
        ];
        canned.extend(later);
        let harness = Harness::new(canned);
        let mut store = greeted(&harness);
        store.apply(&harness.run(store.request(summarize_input(""))));
        store.apply(&harness.run(store.request(later_query("read this log"))));
        (harness, store)
    };

    let (mut harness, store) = failed_after_a_summary(vec![
        answer_using("Done.", 3_000),
        answer_using("Done.", 3_000),
    ]);
    harness.auto_compact_tokens = Some(1);
    harness.run(store.request(later_query("just the end")));
    let sent = chat_messages_sent(&harness, 3);
    assert!(content(&sent[1]).contains("read this log"));
    assert!(content(&sent[1]).ends_with("just the end"));

    let (harness, store) = failed_after_a_summary(vec![
        Canned::status(400, OVERFLOW),
        summary_answer(),
        answer_using("Done.", 3_000),
    ]);
    let events = harness.run(store.request(later_query("just the end")));
    assert!(is_done(&events), "{:?}", finished(&events).reason);
    let compaction = chat_messages_sent(&harness, 4);
    assert!(content(&compaction[1]).contains("read this log"));
    assert!(!content(&compaction[1]).contains("just the end"));
    let sent = chat_messages_sent(&harness, 5);
    assert!(!content(&sent[1]).contains("read this log"));
    assert!(content(&sent[1]).ends_with("just the end"));
}

#[test]
fn a_prompt_right_after_a_compaction_is_sent_without_another() {
    let cases = [
        (
            "past the user's count",
            Some(1),
            answer_using("Yes.", 3_000),
        ),
        ("refused as too long", None, Canned::status(400, OVERFLOW)),
    ];
    for (case, count, response) in cases {
        let mut harness = Harness::new(vec![
            answer_using("Hello", 64_000),
            summary_answer(),
            response,
            summary_answer(),
            answer_using("Yes.", 3_000),
        ]);
        let mut store = greeted(&harness);
        store.apply(&harness.run(store.request(summarize_input(""))));
        harness.auto_compact_tokens = count;

        store.apply(&harness.run(store.request(later_query("sure?"))));

        assert_eq!(harness.transport.requests().len(), 3, "{case}");
        let sent = chat_messages_sent(&harness, 2);
        assert!(content(&sent[1]).ends_with("sure?"), "{case}");
        let summaries = lines(store.root())
            .iter()
            .filter(|line| line.starts_with("summary:"))
            .count();
        assert_eq!(summaries, 1, "{case}");
    }
}

#[test]
fn compact_with_nothing_answered_since_the_last_one_is_refused() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        summary_answer(),
        Canned::status(401, ""),
        summary_answer(),
        summary_answer(),
    ]);
    let mut store = greeted(&harness);
    let first = harness.run(store.request(summarize_input("")));
    store.apply(&first);

    let again = harness.run(store.request(summarize_input("")));
    store.apply(&harness.run(store.request(later_query("sure?"))));
    let before = lines(store.root());
    let after_a_failed_prompt = harness.run(store.request(summarize_input("")));
    store.apply(&after_a_failed_prompt);

    for events in [&again, &after_a_failed_prompt] {
        assert_eq!(card(events).code, "nothing_to_compact");
        assert_eq!(reported(events), reported(&first));
    }
    assert_eq!(lines(store.root()), before);
    assert_eq!(harness.transport.requests().len(), 3);
}

/// The number of images in each call the endpoint got.
fn images_sent(harness: &Harness) -> Vec<usize> {
    (0..harness.transport.requests().len())
        .map(|index| image_urls(&chat_messages_sent(harness, index)).len())
        .collect()
}

#[test]
fn images_the_endpoint_refused_stay_out_of_the_request_s_calls_after_a_compaction() {
    let refuses_images = || Canned::status(400, &error_body("image_url is not supported"));
    let overflow = || Canned::status(400, OVERFLOW);
    let picture = |query| with_image(later_query(query), PNG_BASE64.as_bytes());

    // The call that tells the model what was wrong with its first round is too long.
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        refuses_images(),
        calling(&[("call_a", "read_files", "{")], "tool_calls"),
        overflow(),
        summary_answer(),
        answer_using("I cannot see it.", 3_000),
    ]);
    let store = greeted(&harness);
    let events = harness.run(with_read_files(store.request(picture(FOLLOW_UP))));
    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(images_sent(&harness), [0, 1, 0, 0, 0, 0]);
    let answered = chat_messages_sent(&harness, 5);
    assert!(content(&answered[1]).ends_with(prompt::IMAGE_NOT_ACCEPTED));

    // The compaction call is the one that is refused.
    let mut harness = Harness::new(vec![
        refuses_images(),
        answer_using("I cannot see it.", 64_000),
        refuses_images(),
        summary_answer(),
        answer_using("Nor this one.", 3_000),
    ]);
    let mut store = Store::default();
    store.apply(&harness.run(request(vec![], "", picture("what is this?"))));
    harness.auto_compact_tokens = Some(60_000);
    let events = harness.run(store.request(picture(FOLLOW_UP)));
    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(images_sent(&harness), [1, 0, 1, 0, 0]);

    // Both ranges of the compaction hold an image.
    let harness = Harness::new(vec![
        refuses_images(),
        answer_using("I cannot see it.", 64_000),
        refuses_images(),
        overflow(),
        overflow(),
        summary_answer(),
        answer_using("I still cannot.", 3_000),
    ]);
    let mut store = Store::default();
    store.apply(&harness.run(request(vec![], "", picture("what is this?"))));
    let events = harness.run(store.request(later_query("look again")));
    assert!(is_done(&events), "{:?}", finished(&events).reason);
    assert_eq!(images_sent(&harness), [1, 0, 1, 0, 0, 0, 0]);
}

#[test]
fn compact_that_cannot_start_offers_no_retry() {
    let harness = Harness::new(vec![answer_using("Hello", 64_000)]);
    let store = greeted(&harness);
    let refused = |input| {
        collect(refuse(
            store.request(input),
            ResolveError::NoEndpointConfigured,
            harness.env(),
        ))
    };

    let compact = refused(summarize_input(""));
    let prompt = refused(later_query("sure?"));

    assert_eq!(card(&compact).code, card(&prompt).code);
    assert_eq!(action_names(card(&compact)), ["open_settings"]);
    assert_eq!(action_names(card(&prompt)), ["open_settings", "retry"]);
}

/// The model never sees the unfinished summary between the compaction point and the last answered
/// round, so a narrower range would cover nothing but the point.
#[test]
fn an_unfinished_summary_does_not_make_a_narrower_compaction() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        summary_answer(),
        read_files_round("call_b", "Now b.rs.", B_ARGS),
        Canned::status(400, OVERFLOW),
        Canned::status(400, OVERFLOW),
        summary_answer(),
        answer_using("Read.", 3_000),
    ]);
    let mut store = greeted(&harness);
    store.apply(&harness.run(store.request(summarize_input(""))));
    leave_unfinished_summary(&mut store);
    store.apply(&harness.run(with_read_files(store.request(resume_input()))));

    let events = harness.run(read_returned(&store, "/repo/b.rs", 'b'));

    assert_eq!(harness.transport.requests().len(), 5);
    assert_eq!(card(&events).code, "context_overflow");
    assert_eq!(transaction_actions(&events), ["begin", "rollback"]);
}

/// A turn in which the model only thought shows it nothing later, so its prompt still waits.
#[test]
fn neither_range_of_a_compaction_covers_a_prompt_that_only_got_thoughts() {
    let overflow = || Canned::status(400, OVERFLOW);
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        Canned::sse(&[
            reasoning("reasoning", "hmm"),
            finish("stop"),
            usage(64_100, 5),
        ]),
        overflow(),
        overflow(),
        summary_answer(),
        answer_using("A logo.", 3_000),
    ]);
    let mut store = greeted(&harness);
    store.apply(&harness.run(store.request(later_query(FOLLOW_UP))));

    let events = harness.run(store.request(later_query("well?")));

    assert!(is_done(&events), "{:?}", finished(&events).reason);
    for compaction in [3, 4] {
        assert!(!text_of(&chat_messages_sent(&harness, compaction)).contains(FOLLOW_UP));
    }
    let answered = chat_messages_sent(&harness, 5);
    let prompts = content(answered.last().unwrap());
    assert!(prompts.contains(FOLLOW_UP));
    assert!(prompts.ends_with("well?"));
}

/// The user stops a prompt while the conversation is compacted for it. The request wrote what it
/// brought before the summary, so the task keeps it, and the model gets the prompt whole with the
/// next one.
#[test]
fn a_stop_during_a_compaction_loses_neither_the_prompt_nor_a_result() {
    let cut_short = || Canned::sse(&[text("The user said")]).hanging();
    let cases = [
        ("before the summary has text", vec![Canned::Hang], 1),
        ("in the middle of the summary", vec![cut_short()], 1),
        (
            "once the summary is written",
            vec![summary_answer(), Canned::Hang],
            0,
        ),
    ];
    for (case, responses, unfinished) in cases {
        let mut canned = vec![answer_using("Hello", 240_000)];
        canned.extend(responses);
        if unfinished > 0 {
            canned.push(summary_answer());
        }
        canned.push(answer_using("A crate.", 3_000));
        let harness = Harness::new(canned);
        let mut store = greeted(&harness);

        let stopped = store.request(later_query("what is in /repo?"));
        stop_when_it_hangs(&harness, &mut store, stopped);
        let store = store.restored();
        let events = harness.run(store.request(later_query("go on")));

        let kept = lines(store.root());
        assert_eq!(kept[2], "query:what is in /repo?", "{case}");
        let cut = kept.iter().filter(|line| line.ends_with(":unfinished"));
        assert_eq!(cut.count(), unfinished, "{case}");
        assert!(is_done(&events), "{case}: {:?}", finished(&events).reason);
        let calls = harness.transport.requests().len();
        let answered = chat_messages_sent(&harness, calls - 1);
        assert_eq!(roles(&answered), ["system", "user"], "{case}");
        let prompt = content(&answered[1]);
        assert!(prompt.starts_with("Summary of the earlier"), "{case}");
        assert!(prompt.contains(SUMMARY), "{case}");
        assert!(prompt.contains("what is in /repo?"), "{case}");
        assert!(prompt.ends_with("go on"), "{case}");
    }

    let harness = Harness::new(vec![
        Canned::sse(&[
            call_pieces(&[(Some(0), Some("call_a"), Some("read_files"), Some(A_ARGS))]),
            finish("tool_calls"),
            usage(240_000, 5),
        ]),
        cut_short(),
    ]);
    let mut store = Store::default();
    store.apply(&harness.run(with_read_files(first_request("what is in a.rs?"))));
    let returned = read_returned(&store, "/repo/a.rs", 'a');
    stop_when_it_hangs(&harness, &mut store, returned);
    assert_eq!(
        lines(store.root()),
        [
            "query:what is in a.rs?",
            "call",
            "result",
            "summary:The user said:unfinished"
        ]
    );
}
