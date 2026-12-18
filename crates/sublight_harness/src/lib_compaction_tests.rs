//! Context usage and compaction: what each stream reports of the context window, and how a summary
//! replaces the history before it in the main model's input.

use api::message::summarization::SummaryType;
use api::response_event::stream_finished::ConversationUsageMetadata;

use super::*;
use crate::server_data::InputUsage;

const SUMMARY: &str = "The user said hello and asked about the repository.";
const OVERFLOW: &str = r#"{"error":{"message":"too long","code":"context_length_exceeded"}}"#;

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

#[test]
fn an_unfinished_summary_is_no_compaction_point() {
    let harness = Harness::new(vec![
        answer_using("Hello", 64_000),
        answer_using("Again", 64_100),
    ]);
    let mut store = greeted(&harness);
    // What a Stop in the middle of a summary leaves in the task.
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
            "the compaction call is refused",
            vec![Canned::status(400, OVERFLOW), Canned::status(400, OVERFLOW)],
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
