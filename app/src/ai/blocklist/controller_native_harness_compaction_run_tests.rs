//! The harness compacting a conversation through the real controller: the requests the controller
//! sends go to the in-process harness, which calls a scripted endpoint on loopback. Compaction
//! requests are told apart by the compaction prompt that ends them.

use std::io::Write as _;
use std::sync::mpsc::{Sender, channel};

use settings::Setting as _;

use super::*;
use crate::ai::blocklist::SlashCommandRequest;
use crate::ai::native_harness::context_window::{auto_compact_tokens, auto_compact_tokens_setting};
use crate::settings::AISettings;

const COMPACTION_PROMPT_START: &str = "Summarize the conversation so far.";
const SUMMARY_HEADER: &str = "Summary of the earlier conversation";
const ANSWER: &str = "Done.";
const PROMPT_TOKENS: u64 = 64_000;

/// Answers every Chat Completions request on `endpoint`: a compaction request with [`SUMMARY`],
/// anything else with [`ANSWER`], each reporting [`PROMPT_TOKENS`] input tokens.
fn script_endpoint(endpoint: &mut mockito::Server) -> (Bodies, mockito::Mock) {
    let bodies = Bodies::default();
    let recorded = bodies.clone();
    let mock = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            let body: serde_json::Value = serde_json::from_slice(request.body().unwrap()).unwrap();
            let reply = if is_compaction(&body) {
                SUMMARY
            } else {
                ANSWER
            };
            recorded.lock().unwrap().push(body);
            [
                serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": reply } }] }),
                serde_json::json!({
                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                }),
                serde_json::json!({
                    "choices": [],
                    "usage": { "prompt_tokens": PROMPT_TOKENS, "completion_tokens": 5 }
                }),
            ]
            .iter()
            .map(|payload| format!("data: {payload}\n\n"))
            .chain(["data: [DONE]\n\n".to_owned()])
            .collect::<String>()
            .into_bytes()
        })
        .create();
    (bodies, mock)
}

/// Whether `body` asks for a summary. The compaction prompt ends the last user message, which also
/// holds an earlier summary when nothing followed it.
fn is_compaction(body: &serde_json::Value) -> bool {
    last_user_text(body).contains(COMPACTION_PROMPT_START)
}

/// The text of the first user message of `body`, which carries the summary after a compaction.
fn first_user_text(body: &serde_json::Value) -> String {
    body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|m| m["role"] == "user"))
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// A pane offline with the harness answering from [`script_endpoint`], and a conversation that has
/// had its first turn and is selected for the input.
async fn scripted_pane_with_first_turn(
    app: &mut App,
    endpoint: &mut mockito::Server,
) -> (ControllerHarness, Bodies, mockito::Mock, AIConversationId) {
    let (bodies, mock) = script_endpoint(endpoint);
    let harness = logged_out_pane(app);
    use_local_endpoint(app, &harness, &endpoint.url());
    let conversation_id = new_conversation(app, &harness);
    first_turn(app, &harness, conversation_id).await;
    select_conversation(app, &harness, conversation_id);
    (harness, bodies, mock, conversation_id)
}

/// Sends `text` as a prompt and waits until the endpoint has been called `calls` times in all and
/// the turn has ended.
async fn prompt_and_wait(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    text: &str,
    bodies: &Bodies,
    calls: usize,
) {
    harness.send_prompt_in(app, conversation_id, text);
    settle_slowly(app, |app| {
        bodies.lock().unwrap().len() == calls
            && status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
}

fn usage(app: &App, conversation_id: AIConversationId) -> (f32, bool) {
    with_conversation(app, conversation_id, |conversation| {
        (
            conversation.context_window_usage(),
            conversation.was_summarized(),
        )
    })
}

/// The output lines of the exchange at `index`, with the summary's elapsed time left out.
fn shown_outputs(app: &App, conversation_id: AIConversationId, index: usize) -> Vec<String> {
    shown(app, conversation_id)[index]
        .1
        .iter()
        .map(|line| match line.split_once(":Some(") {
            Some((summary, _)) if line.starts_with("summary:") => format!("{summary}:finished"),
            _ => line.clone(),
        })
        .collect()
}

/// With no count set, a short conversation is not compacted. Once the count `/auto-compact` sets
/// (stored as that command stores it) is below what the last call took, the next prompt is
/// compacted first: its exchange shows the finished summary and then the answer, the summary sits
/// after the prompt in the task, and the answer's call starts from the summary.
#[test]
fn the_count_auto_compact_sets_compacts_the_next_prompt_before_it_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;

        prompt_and_wait(&mut app, &harness, conversation_id, "first", &bodies, 1).await;
        assert!(!is_compaction(&bodies.lock().unwrap()[0]));
        assert!(!usage(&app, conversation_id).1);

        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .auto_compact_tokens
                .set_value(Some(50_000), ctx)
                .expect("the count is stored");
        });
        assert_eq!(app.read(auto_compact_tokens), Some(50_000));
        assert_eq!(auto_compact_tokens_setting(), Some(50_000));
        prompt_and_wait(
            &mut app,
            &harness,
            conversation_id,
            "and the zebras?",
            &bodies,
            3,
        )
        .await;

        let sent = bodies.lock().unwrap().clone();
        assert!(is_compaction(&sent[1]));
        assert!(!serde_json::to_string(&sent[1]).unwrap().contains("zebras"));
        assert!(first_user_text(&sent[2]).starts_with(SUMMARY_HEADER));
        assert!(last_user_text(&sent[2]).ends_with("and the zebras?"));
        assert_eq!(
            shown_outputs(&app, conversation_id, 2),
            [
                format!("summary:{SUMMARY}:finished"),
                format!("text:{ANSWER}")
            ]
        );
        assert_eq!(
            next_request_lines(&app, conversation_id)[4..],
            [
                "user_query:and the zebras?".to_owned(),
                summary_line("finished"),
                format!("output:{ANSWER}"),
            ]
        );
        assert!(!is_summarizing(&app, conversation_id));
        assert_eq!(usage(&app, conversation_id), (0.25, true));
    });
}

/// The share of the window the endpoint's reported input takes reaches the conversation after each
/// turn, and a restore keeps it.
#[test]
fn the_usage_the_harness_reports_reaches_the_conversation_and_survives_a_restore() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;
        let mut persistence = PersistenceLog::install(&mut app);

        prompt_and_wait(&mut app, &harness, conversation_id, "first", &bodies, 1).await;

        assert_eq!(usage(&app, conversation_id), (0.25, false));
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(
            (restored.context_window_usage(), restored.was_summarized()),
            (0.25, false)
        );
    });
}

/// `/compact` typed as a prompt runs one compaction on the history as it stands, with the text after
/// the command as what the user asked for in particular, and finishes without an answer. The summary
/// is the exchange's output and the compaction point of the next request, which the user goes on
/// with; a second `/compact` before that has nothing to summarize and calls no model. `/compact-and`
/// typed as a prompt is `/compact` followed by "-and ...", which is no prompt: it compacts and loses
/// its follow-up.
#[test]
fn compact_runs_one_compaction_and_the_user_goes_on_from_the_summary() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;
        let history = next_request_tasks(&app, conversation_id);

        harness.send_prompt_in(&mut app, conversation_id, "/compact keep the file names");
        assert_eq!(
            next_request_tasks(&app, conversation_id),
            history,
            "the request carries the history as it stands"
        );
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 1
                && status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let compaction = bodies.lock().unwrap()[0].clone();
        assert!(is_compaction(&compaction));
        assert!(
            last_user_text(&compaction)
                .ends_with("\n\nThe user asked for this in particular: keep the file names"),
        );
        assert_eq!(
            shown(&app, conversation_id)[1].0,
            vec![format!("summarize:{:?}", Some("keep the file names"))]
        );
        assert_eq!(
            shown_outputs(&app, conversation_id, 1),
            [format!("summary:{SUMMARY}:finished")]
        );
        assert_eq!(
            next_request_lines(&app, conversation_id),
            [
                "user_query:say hello".to_owned(),
                "output:Hello".to_owned(),
                summary_line("finished"),
            ]
        );
        assert!(usage(&app, conversation_id).1);

        harness.send_prompt_in(&mut app, conversation_id, "/compact");
        settle_slowly(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Error)
        })
        .await;
        assert_eq!(bodies.lock().unwrap().len(), 1);
        assert_eq!(next_request_lines(&app, conversation_id).len(), 3);

        prompt_and_wait(&mut app, &harness, conversation_id, "go on", &bodies, 2).await;
        let answered = bodies.lock().unwrap()[1].clone();
        assert!(first_user_text(&answered).starts_with(SUMMARY_HEADER));
        assert!(last_user_text(&answered).ends_with("go on"));
        assert!(
            !serde_json::to_string(&answered)
                .unwrap()
                .contains("say hello")
        );
        assert_eq!(
            shown(&app, conversation_id)[3],
            (
                vec!["user_query:go on".to_owned()],
                vec![format!("text:{ANSWER}")]
            )
        );

        prompt_and_wait(
            &mut app,
            &harness,
            conversation_id,
            "/compact-and now fix it",
            &bodies,
            3,
        )
        .await;
        assert_eq!(
            shown(&app, conversation_id)[4].0,
            vec!["summarize:None".to_owned()]
        );
        let compaction = bodies.lock().unwrap()[2].clone();
        assert!(is_compaction(&compaction));
        assert!(
            !serde_json::to_string(&compaction)
                .unwrap()
                .contains("now fix it")
        );
        assert!(queue(&app, conversation_id).is_empty());
    });
}

/// What the workspace does for `/compact-and now fix it`: the summarize request goes out and the
/// follow-up waits in the queue. Once the harness has written the summary and the stream ends, the
/// follow-up goes out, starting from the summary.
#[test]
fn compact_and_sends_its_follow_up_after_the_summary() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _queued_prompts_v2 = FeatureFlag::QueuedPromptsV2.override_enabled(true);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;

        harness.terminal.update(&mut app, |view, ctx| {
            view.ai_controller().update(ctx, |controller, ctx| {
                controller.send_slash_command_request(
                    SlashCommandRequest::Summarize { prompt: None },
                    ctx,
                );
            });
            view.enqueue_followup_prompt(
                "now fix it".to_owned(),
                QueuedQueryOrigin::CompactAndSlashCommand,
                conversation_id,
                ctx,
            );
        });
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 2
                && status(app, conversation_id) == Some(ConversationStatus::Success)
                && queue(app, conversation_id).is_empty()
        })
        .await;

        let sent = bodies.lock().unwrap().clone();
        assert!(is_compaction(&sent[0]));
        assert!(first_user_text(&sent[1]).starts_with(SUMMARY_HEADER));
        assert!(last_user_text(&sent[1]).ends_with("now fix it"));
        let inputs: Vec<_> = shown(&app, conversation_id)
            .into_iter()
            .map(|(inputs, _)| inputs)
            .collect();
        assert_eq!(
            inputs,
            vec![
                vec!["user_query:say hello".to_owned()],
                vec!["summarize:None".to_owned()],
                vec!["user_query:now fix it".to_owned()],
            ]
        );
        assert_eq!(
            shown_outputs(&app, conversation_id, 1),
            [format!("summary:{SUMMARY}:finished")]
        );
    });
}

/// From now on `endpoint` begins an answer with "Do" and leaves it open until the returned sender
/// is dropped. Compaction requests are answered as before.
fn hold_answers(endpoint: &mut mockito::Server) -> (Sender<()>, mockito::Mock) {
    let (release, held) = channel();
    let held = Mutex::new(held);
    let mock = endpoint
        .mock("POST", "/v1/chat/completions")
        .match_request(|request| {
            !is_compaction(&serde_json::from_slice(request.body().unwrap()).unwrap())
        })
        .with_header("content-type", "text/event-stream")
        .with_chunked_body(move |body| {
            let opening =
                serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": "Do" } }] });
            body.write_all(format!("data: {opening}\n\n").as_bytes())?;
            // Returns an error once the sender is dropped, which is the release.
            let _ = held.lock().unwrap().recv();
            Ok(())
        })
        .create();
    (release, mock)
}

/// Stopping an answer that a compaction came before ends the stream without a report, so the usage
/// is that of the history the stop leaves: the summary, and not the input it replaced. The stopped
/// conversation is stored that way.
#[test]
fn stopping_an_answer_after_a_compaction_leaves_the_usage_of_the_summary() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;
        let mut persistence = PersistenceLog::install(&mut app);
        prompt_and_wait(&mut app, &harness, conversation_id, "first", &bodies, 1).await;
        assert_eq!(usage(&app, conversation_id), (0.25, false));
        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .auto_compact_tokens
                .set_value(Some(50_000), ctx)
                .expect("the count is stored");
        });

        let (_release, _held) = hold_answers(&mut endpoint);
        harness.send_prompt_in(&mut app, conversation_id, "and the zebras?");
        settle_slowly(&mut app, |app| {
            shown_outputs(app, conversation_id, 2)
                == [format!("summary:{SUMMARY}:finished"), "text:Do".to_owned()]
        })
        .await;
        harness.update_controller(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            );
        });
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Cancelled)
        })
        .await;

        let stopped = usage(&app, conversation_id);
        assert!(stopped.1, "the summary was written");
        assert!(
            stopped.0 > 0.0 && stopped.0 < 0.25,
            "less than the input the summary replaced: {}",
            stopped.0
        );
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(
            (restored.context_window_usage(), restored.was_summarized()),
            stopped
        );
    });
}

/// Selects a model of the endpoint at `url` for which the user set a context window of `tokens`.
fn use_model_with_window(app: &mut App, harness: &ControllerHarness, url: &str, tokens: u32) {
    const MODEL_ID: &str = "model-with-a-window";
    app.update(|ctx| {
        custom_endpoints::add(
            CustomEndpointParams {
                name: "Endpoint with a window".to_owned(),
                url: format!("{url}/v1"),
                api_key: String::new(),
                models: vec![(
                    LOCAL_MODEL.to_owned(),
                    None,
                    Some(MODEL_ID.to_owned()),
                    Some(tokens),
                )],
                schema: CustomEndpointSchema::OpenaiChatCompletions,
            },
            ctx,
        )
    })
    .expect("a local endpoint without a key is saved");
    select_model(app, harness, MODEL_ID);
}

/// A rewind shows the usage of the history it leaves, against the window of the selected model as
/// a response would: what the last call still in it took, and summarized only while the summary is
/// in it.
#[test]
fn rewinding_shows_the_usage_the_rest_of_the_history_holds() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            scripted_pane_with_first_turn(&mut app, &mut endpoint).await;
        use_model_with_window(&mut app, &harness, &endpoint.url(), 128_000);
        let mut persistence = PersistenceLog::install(&mut app);
        prompt_and_wait(&mut app, &harness, conversation_id, "first", &bodies, 1).await;
        prompt_and_wait(&mut app, &harness, conversation_id, "/compact", &bodies, 2).await;
        let compacted = usage(&app, conversation_id);
        assert!(
            compacted.0 > 0.0 && compacted.0 < 0.5 && compacted.1,
            "{compacted:?}"
        );
        prompt_and_wait(&mut app, &harness, conversation_id, "go on", &bodies, 3).await;
        assert_eq!(usage(&app, conversation_id), (0.5, true));

        let exchanges = exchange_ids(&app, conversation_id);
        for (from, expected) in [(3, compacted), (2, (0.5, false)), (1, (0.0, false))] {
            rewind(&mut app, conversation_id, exchanges[from]);
            assert_eq!(
                usage(&app, conversation_id),
                expected,
                "after rewinding to before exchange {from}"
            );
            let restored = persistence.restored(&mut app, conversation_id).await;
            assert_eq!(
                (restored.context_window_usage(), restored.was_summarized()),
                expected
            );
        }
    });
}
