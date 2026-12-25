//! Questions about a command of the user's that the harness does not answer, driven through the
//! controller: whatever stops the answer, the conversation keeps the question and how its turn
//! ended, and the next question is answered.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use super::*;
use crate::ai::agent::AIAgentExchange;
use crate::ai::blocklist::block::cli::CLISubagentView;

const NO_ENDPOINT: &str = "No model endpoint";
const UNSUPPORTED_PROTOCOL: &str = "Protocol not supported yet";
const REJECTED: &str = "The request was rejected";
const KEY_NEEDED: &str = "The endpoint needs an API key";

/// The id of a model on an endpoint whose protocol the harness does not speak.
const UNSPOKEN_MODEL_ID: &str = "00000000-0000-4000-8000-00000000a7c0";

/// A Chat Completions stream that fails at once with the error `code`.
fn stream_error(code: u16) -> Vec<u8> {
    let payload = serde_json::json!({ "error": { "message": "refused", "code": code } });
    format!("data: {payload}\n\n").into_bytes()
}

/// The title of the card `exchange` ended with.
fn card_title(exchange: &AIAgentExchange) -> Option<String> {
    match &exchange.output_status {
        AIAgentOutputStatus::Finished {
            finished_output:
                FinishedAIAgentOutput::Error {
                    error: RenderableAIError::ChatGPTSubscriptionError { title, .. },
                    ..
                },
        } => Some(title.clone()),
        _ => None,
    }
}

/// What the command's block shows of the agent: the queries and the card of the last exchange of
/// the subtask the block is monitored under, which the subagent's view on the block draws. `None`
/// while the block draws no such view.
fn shown_on_the_block(
    command: &UserCommand,
    app: &App,
    conversation_id: AIConversationId,
) -> Option<(Vec<String>, Option<String>)> {
    let window = app.read(|ctx| command.harness().terminal.window_id(ctx));
    if app
        .views_of_type::<CLISubagentView>(window)
        .unwrap_or_default()
        .is_empty()
    {
        return None;
    }
    let subtask = command.block(|block| {
        (block.is_agent_monitoring() && !block.is_eligible_for_agent_handoff())
            .then(|| block.cli_subagent_task_id().cloned())
            .flatten()
    })?;
    with_conversation(app, conversation_id, |conversation| {
        let last = conversation.get_task(&subtask)?.last_exchange()?;
        let queries = last
            .input
            .iter()
            .filter_map(|input| match input {
                AIAgentInput::UserQuery { query, .. } => Some(query.clone()),
                _ => None,
            })
            .collect();
        Some((queries, card_title(last)))
    })
}

/// The card on the exchange of `query` among the exchanges the conversation lists.
fn kept_card(app: &App, conversation_id: AIConversationId, query: &str) -> Option<String> {
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .all_exchanges()
            .into_iter()
            .filter(|exchange| has_query(&exchange.input, query))
            .find_map(card_title)
    })
}

impl UserCommand {
    /// Waits until the turn of the question just sent ends with a card, and returns its
    /// conversation.
    async fn refused(&self, app: &mut App) -> AIConversationId {
        let harness = self.harness();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let conversation = active_conversation(app, harness);
            let status = conversation.and_then(|id| conversation_status(app, id));
            if status == Some(ConversationStatus::Error) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no card: status {status:?}, exchanges {:?}",
                conversation.map(|id| with_conversation(app, id, exchange_lines)),
            );
            Timer::after(Duration::from_millis(5)).await;
        }
        let_requests_arrive(app).await;
        active_conversation(app, harness).expect("the question opened a conversation")
    }

    /// Asks [`SECOND`] in `conversation_id` and waits for the subagent's answer, the model call
    /// numbered `model_calls`; returns the subtask's history.
    async fn asks_again(
        &self,
        app: &mut App,
        conversation_id: AIConversationId,
        model_calls: usize,
    ) -> Vec<String> {
        self.harness().send_prompt_in(app, conversation_id, SECOND);
        self.answered(app, model_calls).await;
        let subtask = self
            .block(|block| block.cli_subagent_task_id().cloned())
            .expect("the block names its subtask");
        lines(&next_request_task(
            app,
            conversation_id,
            &subtask.to_string(),
        ))
    }
}

/// Without a model endpoint, a question about a command of the user's ends with the card that says
/// so, on the question, which the conversation keeps and the command's block shows. Once an
/// endpoint is set, the next question goes to the same subtask and the subagent answers both.
#[test]
fn without_an_endpoint_a_question_shows_its_card_and_the_next_one_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let pane = HarnessPane::without_endpoint(&mut app, vec![chat_answer(&[ANSWER])]);
        let command = UserCommand::in_pane(&mut app, pane);
        command.tag_in(&mut app);
        type_prompt(&mut app, command.harness(), QUESTION);
        let conversation_id = command.refused(&mut app).await;

        assert_eq!(
            shown_on_the_block(&command, &app, conversation_id),
            Some((vec![QUESTION.to_owned()], Some(NO_ENDPOINT.to_owned())))
        );
        assert_eq!(
            kept_card(&app, conversation_id, QUESTION).as_deref(),
            Some(NO_ENDPOINT)
        );
        assert_eq!(command.pane.model_calls(), 0);

        command.pane.use_endpoint(&mut app);
        let subtask = command.asks_again(&mut app, conversation_id, 1).await;
        assert_eq!(subtask.first(), Some(&format!("user_query:{QUESTION}")));
        assert_eq!(subtask.last(), Some(&format!("output:{ANSWER}")));
        assert_eq!(
            shown_on_the_block(&command, &app, conversation_id).map(|(_, card)| card),
            Some(None),
            "the block shows the answer's turn"
        );
        let input = user_texts(&command.pane.model_input(0)).join("\n\n");
        assert!(
            input.contains(QUESTION) && input.contains(SECOND),
            "the subagent reads both questions: {input}"
        );
    });
}

/// A selected model on an endpoint whose protocol the harness does not speak ends a question with
/// that card, on the question; with a model it speaks, the next question is answered.
#[test]
fn a_question_to_a_model_the_harness_cannot_speak_to_shows_its_card_and_the_next_one_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let pane = HarnessPane::without_endpoint(&mut app, vec![chat_answer(&[ANSWER])]);
        let url = format!("{}/v1", pane.endpoint.url());
        app.update(|ctx| {
            custom_endpoints::add(
                CustomEndpointParams {
                    name: "Unspoken endpoint".to_owned(),
                    url,
                    api_key: String::new(),
                    models: vec![(
                        "unspoken-model".to_owned(),
                        None,
                        Some(UNSPOKEN_MODEL_ID.to_owned()),
                        None,
                    )],
                    schema: CustomEndpointSchema::AnthropicMessages,
                },
                ctx,
            )
        })
        .expect("the endpoint is saved");
        select_model(&mut app, &pane.harness, UNSPOKEN_MODEL_ID);
        let command = UserCommand::in_pane(&mut app, pane);
        command.tag_in(&mut app);
        type_prompt(&mut app, command.harness(), QUESTION);
        let conversation_id = command.refused(&mut app).await;

        assert_eq!(
            shown_on_the_block(&command, &app, conversation_id),
            Some((
                vec![QUESTION.to_owned()],
                Some(UNSUPPORTED_PROTOCOL.to_owned())
            ))
        );
        assert_eq!(
            kept_card(&app, conversation_id, QUESTION).as_deref(),
            Some(UNSUPPORTED_PROTOCOL)
        );

        command.pane.use_endpoint(&mut app);
        let subtask = command.asks_again(&mut app, conversation_id, 1).await;
        assert_eq!(subtask.last(), Some(&format!("output:{ANSWER}")));
    });
}

/// When the subagent's first model call fails, as an endpoint error or a refusal of its input, the
/// card shows on the question and the next question is answered.
#[test]
fn a_question_whose_first_model_call_fails_shows_its_card_and_the_next_one_is_answered() {
    for (failure, title) in [
        (stream_error(400), REJECTED),
        (stream_error(401), KEY_NEEDED),
    ] {
        App::test((), |mut app| async move {
            let _offline = override_offline_on_all_threads(true);
            let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
            let command = UserCommand::start(&mut app, vec![failure, chat_answer(&[ANSWER])]);
            command.tag_in(&mut app);
            type_prompt(&mut app, command.harness(), QUESTION);
            let conversation_id = command.refused(&mut app).await;

            assert_eq!(
                shown_on_the_block(&command, &app, conversation_id),
                Some((vec![QUESTION.to_owned()], Some(title.to_owned()))),
                "{title}"
            );
            assert_eq!(
                kept_card(&app, conversation_id, QUESTION).as_deref(),
                Some(title),
                "{title}"
            );
            assert_eq!(command.pane.model_calls(), 1, "{title}");

            let subtask = command.asks_again(&mut app, conversation_id, 2).await;
            assert_eq!(subtask.last(), Some(&format!("output:{ANSWER}")), "{title}");
        });
    }
}

/// A model endpoint whose first answer stays open without a word until the client hangs up, which
/// the returned flag records; its later answers are [`ANSWER`]. Also returns the number of calls it
/// took.
fn silent_first_endpoint(
    endpoint: &mut mockito::Server,
) -> (mockito::Mock, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let hung_up = Arc::new(AtomicBool::new(false));
    let (counted, noticed) = (calls.clone(), hung_up.clone());
    let mock = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_chunked_body(move |body| {
            if counted.fetch_add(1, Ordering::SeqCst) > 0 {
                return body.write_all(&chat_answer(&[ANSWER]));
            }
            loop {
                thread::sleep(Duration::from_millis(20));
                if let Err(error) = body.write_all(b": keepalive\n\n") {
                    noticed.store(true, Ordering::SeqCst);
                    return Err(error);
                }
            }
        })
        .create();
    (mock, calls, hung_up)
}

/// What Stop leaves while the subagent's first model call for a question is under way.
#[derive(Debug, PartialEq)]
struct StoppedQuestion {
    status: Option<ConversationStatus>,
    exchanges: Vec<String>,
    still_running: bool,
    endpoint_hung_up: bool,
}

/// Stop while the subagent's first model call for a question runs hangs up on the endpoint and
/// cancels the question's turn, but leaves the conversation in progress, as when the user takes a
/// command back from the agent; the next question is answered.
#[test]
fn stop_during_a_question_s_first_model_call_leaves_the_next_question_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, hung_up) = silent_first_endpoint(&mut endpoint);
        let pane = HarnessPane::without_endpoint(&mut app, vec![]);
        use_local_endpoint(&mut app, &pane.harness, &endpoint.url());
        let command = UserCommand::in_pane(&mut app, pane);
        let harness = command.harness();
        command.tag_in(&mut app);
        type_prompt(&mut app, harness, QUESTION);
        settle_slowly(&mut app, |_| calls.load(Ordering::SeqCst) == 1).await;
        let conversation_id =
            active_conversation(&app, harness).expect("the question's conversation");

        harness.terminal.update(&mut app, |view, ctx| {
            view.handle_action(&TerminalAction::CtrlC, ctx)
        });
        let_requests_arrive(&mut app).await;
        let subtask = command
            .block(|block| block.cli_subagent_task_id().cloned())
            .map(|id| id.to_string())
            .unwrap_or_default();
        let root = optimistic_root_id(&app, conversation_id).to_string();
        let observed = StoppedQuestion {
            status: conversation_status(&app, conversation_id),
            exchanges: with_conversation(&app, conversation_id, exchange_lines)
                .iter()
                .map(|line| line.replace(&root, "root").replace(&subtask, "cli"))
                .collect(),
            still_running: command.block(Block::is_active_and_long_running),
            endpoint_hung_up: hung_up.load(Ordering::SeqCst),
        };
        assert_eq!(
            observed,
            StoppedQuestion {
                status: Some(ConversationStatus::InProgress),
                exchanges: vec![
                    "root:[]:cancelled".to_owned(),
                    format!("cli:[user_query:{QUESTION}]:cancelled")
                ],
                still_running: true,
                endpoint_hung_up: true,
            }
        );

        harness.send_prompt_in(&mut app, conversation_id, SECOND);
        settle_slowly(&mut app, |app| {
            calls.load(Ordering::SeqCst) == 2
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;
        let answered = with_conversation(&app, conversation_id, exchange_lines);
        assert!(
            answered
                .last()
                .is_some_and(|line| line.ends_with(":success")),
            "{answered:?}"
        );
        let subtask = command
            .block(|block| block.cli_subagent_task_id().cloned())
            .expect("the block names its subtask");
        assert_eq!(
            lines(&next_request_task(
                &app,
                conversation_id,
                &subtask.to_string()
            ))
            .last(),
            Some(&format!("output:{ANSWER}"))
        );
    });
}
