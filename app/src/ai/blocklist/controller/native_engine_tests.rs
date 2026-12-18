//! Which engine a prompt reaches offline, through the controller's own entry points.
//!
//! Every request here leaves the pane: the request path runs on a background thread, which
//! [`override_offline_on_all_threads`] puts offline too. A prompt the external agent answers ends
//! at once with its install card, since the pane's agent is a program that does not exist; one the
//! harness answers without an endpoint ends with the harness's card. Model endpoints are scripted
//! loopback servers.

use std::io::Read as _;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use std::{env, thread};

use ai::api_keys::{CustomEndpointParams, CustomEndpointSchema};
use settings::Setting as _;
use tempfile::TempDir;
use warp_core::offline::override_offline_on_all_threads;
use warp_multi_agent_api::message::Message as MessageKind;
use warpui::r#async::Timer;
use warpui::{App, AppContext, TypedActionView as _};

use super::super::native_harness_custom_endpoint_tests::{logged_out_pane, select_model};
use super::*;
use crate::ai::agent::conversation::{ConversationDriver, ConversationStatus};
use crate::ai::agent::{
    AIAgentOutputStatus, EntrypointType, FinishedAIAgentOutput, PassiveSuggestionTrigger,
    RenderableAIError,
};
use crate::ai::agent_sdk::driver::harness::acp::local::LocalAgentLaunch;
use crate::ai::agent_sdk::driver::harness::acp::local::link::{
    AgentKind, SessionLink, SessionLinks,
};
use crate::ai::blocklist::block::AIBlockAction;
use crate::ai::blocklist::hooks::test_utils::{ControllerHarness, TestHooks};
use crate::ai::blocklist::{AIBlock, QueuedQuery, QueuedQueryModel, QueuedQueryOrigin};
use crate::ai::custom_endpoints;
use crate::settings::AISettings;
use crate::test_util::terminal::add_window_with_terminal;

/// The card of a turn the external agent was asked to run.
const EXTERNAL_AGENT_CARD: &str = "Local agent not found";
/// The card of a turn the harness was asked to run with no endpoint configured.
const NO_ENDPOINT_CARD: &str = "No model endpoint";
/// The card of a request the harness does not take.
const UNSUPPORTED_CARD: &str = "Not supported yet";
/// The card of a retry that the external agent has no unanswered prompt for.
const NOTHING_TO_RETRY_CARD: &str = "Nothing to retry";
/// The card of a harness turn whose endpoint accepts no connections.
const UNREACHABLE_CARD: &str = "Could not reach the model endpoint";
/// The card of a harness turn whose keyless request the endpoint refused.
const KEY_NEEDED_CARD: &str = "The endpoint needs an API key";
/// A token the harness gives the conversations it answers.
const HARNESS_TOKEN: &str = "native-harness:4a3c2e0d-1b9f-4c8e-8f6a-0d2c1b3a4e5f";
/// A token the external agent gives the conversations it answers.
const PLAIN_TOKEN: &str = "5f0c9b8e-7d0c-4d39-9a51-2b1f4f6d9e11";
const MODEL: &str = "local-model";
const MODEL_ID: &str = "00000000-0000-4000-8000-0000000010ca";
const PASSIVE_REFUSAL: &str = "agent requests to the server are disabled while offline";

/// Bounds every wait, so a turn that goes wrong fails its test instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A pane of a logged-out user whose external agent is not installed.
struct Pane {
    harness: ControllerHarness,
    links: TempDir,
}

impl Pane {
    fn new(app: &mut App) -> Self {
        let harness = logged_out_pane(app);
        Self::with_harness(app, harness)
    }

    /// A pane in a window of its own, in the app this pane set up.
    fn another(&self, app: &mut App) -> Self {
        let hooks = &self.harness.hooks;
        let harness = ControllerHarness {
            hooks: TestHooks {
                adapter: hooks.adapter.clone(),
                runner: hooks.runner.clone(),
                messenger: hooks.messenger.clone(),
            },
            terminal: add_window_with_terminal(app, None),
        };
        Self::with_harness(app, harness)
    }

    fn with_harness(app: &mut App, harness: ControllerHarness) -> Self {
        let links = TempDir::new().unwrap();
        let dir = links.path().to_owned();
        harness.update_controller(app, |controller, _| {
            controller.local_agent.links = SessionLinks::at(dir);
            controller.local_agent.launch = Some(LocalAgentLaunch {
                kind: AgentKind::OPENCODE,
                program: "sublight-test-no-such-agent".to_owned(),
                args: Vec::new(),
                cwd: env::temp_dir(),
                path_env: Some("/nonexistent".to_owned()),
                cancels_on_reject: true,
            });
        });
        Self { harness, links }
    }

    fn prompt_new_conversation(&self, app: &mut App, query: &str) -> AIConversationId {
        self.harness.update_controller(app, |controller, ctx| {
            controller.send_user_query_in_new_conversation(
                query.to_owned(),
                None,
                EntrypointType::UserInitiated,
                None,
                ctx,
            );
            BlocklistAIHistoryModel::as_ref(ctx)
                .active_conversation_id(controller.terminal_surface_id)
                .expect("the prompt opened a conversation")
        })
    }

    fn prompt(&self, app: &mut App, id: AIConversationId, query: &str) {
        self.harness.update_controller(app, |controller, ctx| {
            assert!(controller.send_user_query_in_conversation(query.to_owned(), id, None, ctx));
        });
    }

    /// Shows `conversation` in the pane, as opening it from the conversation list does.
    fn open(&self, app: &mut App, conversation: AIConversation) -> AIConversationId {
        let id = conversation.id();
        let surface = self.harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(surface, vec![conversation], ctx);
                history.set_active_conversation_id(id, surface, ctx);
            });
        });
        id
    }

    fn save_link(&self, id: AIConversationId) {
        SessionLinks::at(self.links.path().to_owned()).save(
            id,
            &SessionLink {
                agent: AgentKind::OPENCODE,
                session_id: "ses_1".to_owned(),
                cwd: PathBuf::from("/work"),
                updated_at: None,
                turn_open: false,
            },
        );
    }

    /// Clicks Retry on the card of the conversation's turn numbered `turn`, counted from 1.
    fn click_retry(&self, app: &mut App, id: AIConversationId, turn: usize) {
        let window = app.read(|ctx| self.harness.terminal.window_id(ctx));
        let blocks = app.views_of_type::<AIBlock>(window).unwrap_or_default();
        let block = app.read(|ctx| {
            blocks
                .into_iter()
                .filter(|block| block.as_ref(ctx).conversation_id() == id)
                .nth(turn - 1)
                .expect("the turn has a block")
        });
        block.update(app, |block, ctx| {
            block.handle_action(&AIBlockAction::ResumeConversation, ctx);
        });
    }

    /// Stops the running turn the way the status bar's Stop button and ctrl-c do.
    fn press_stop(&self, app: &mut App) {
        let status_bar = self.harness.terminal.read(app, |terminal, ctx| {
            terminal.input().as_ref(ctx).agent_status_bar().clone()
        });
        status_bar.update(app, |status_bar, ctx| status_bar.handle_ctrl_c(ctx));
    }
}

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn add_endpoint(app: &mut App, pane: &Pane, url: String) {
    app.update(|ctx| {
        custom_endpoints::add(
            CustomEndpointParams {
                name: "Local endpoint".to_owned(),
                url,
                api_key: String::new(),
                models: vec![(MODEL.to_owned(), None, Some(MODEL_ID.to_owned()))],
                schema: CustomEndpointSchema::OpenaiChatCompletions,
            },
            ctx,
        )
    })
    .expect("a local endpoint without a key is saved");
    select_model(app, &pane.harness, MODEL_ID);
}

/// Lets the app run until `done` holds, failing the test after about [`TIMEOUT`].
async fn wait_until(app: &App, what: &str, done: impl Fn(&AppContext) -> bool) {
    const POLL: Duration = Duration::from_millis(10);
    for _ in 0..TIMEOUT.as_millis() / POLL.as_millis() {
        if app.read(&done) {
            return;
        }
        Timer::after(POLL).await;
    }
    panic!("{what} did not happen within {TIMEOUT:?}");
}

fn conversation(id: AIConversationId, ctx: &AppContext) -> &AIConversation {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .expect("the conversation exists")
}

/// The title of the card the conversation's latest turn ended with.
fn card(id: AIConversationId, ctx: &AppContext) -> Option<String> {
    match &conversation(id, ctx).latest_exchange()?.output_status {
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

/// The card each exchange of the conversation `id` ended with, in any of its tasks.
fn cards(id: AIConversationId, ctx: &AppContext) -> Vec<String> {
    conversation(id, ctx)
        .all_exchanges()
        .into_iter()
        .filter_map(|exchange| match &exchange.output_status {
            AIAgentOutputStatus::Finished {
                finished_output:
                    FinishedAIAgentOutput::Error {
                        error: RenderableAIError::ChatGPTSubscriptionError { title, .. },
                        ..
                    },
            } => Some(title.clone()),
            _ => None,
        })
        .collect()
}

/// Waits for the turn on `id` that `exchanges` brings the conversation to, and returns the card it
/// ended with.
async fn card_of_turn(app: &App, id: AIConversationId, exchanges: usize) -> String {
    wait_until(app, "the turn ends with a card", |ctx| {
        let conversation = conversation(id, ctx);
        conversation.exchange_count() == exchanges
            && conversation.status() == &ConversationStatus::Error
            && card(id, ctx).is_some()
    })
    .await;
    app.read(|ctx| card(id, ctx)).unwrap()
}

fn expected_card(engine: AgentEngine) -> &'static str {
    match engine {
        AgentEngine::DirectModel => NO_ENDPOINT_CARD,
        AgentEngine::ExternalAgent => EXTERNAL_AGENT_CARD,
    }
}

/// The root task's messages in order, one line each.
fn transcript(id: AIConversationId, ctx: &AppContext) -> Vec<String> {
    conversation(id, ctx)
        .get_root_task()
        .into_iter()
        .flat_map(|task| task.messages())
        .filter_map(|message| match &message.message {
            Some(MessageKind::UserQuery(query)) => Some(format!("user: {}", query.query)),
            Some(MessageKind::AgentOutput(output)) => Some(format!("agent: {}", output.text)),
            _ => None,
        })
        .collect()
}

fn task_count(id: AIConversationId, ctx: &AppContext) -> usize {
    conversation(id, ctx).all_tasks().count()
}

fn root_task(id: AIConversationId, ctx: &AppContext) -> String {
    conversation(id, ctx).get_root_task_id().to_string()
}

fn token(id: AIConversationId, ctx: &AppContext) -> Option<String> {
    conversation(id, ctx)
        .server_conversation_token()
        .map(|token| token.as_str().to_owned())
}

#[test]
fn a_new_conversation_goes_to_the_engine_the_setting_names() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        for engine in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, engine);
            let id = pane.prompt_new_conversation(&mut app, "hello");
            assert_eq!(
                card_of_turn(&app, id, 1).await,
                expected_card(engine),
                "{engine:?}"
            );
            app.read(|ctx| {
                assert_eq!(transcript(id, ctx), ["user: hello"]);
                assert_eq!(
                    conversation(id, ctx).driver(),
                    match engine {
                        AgentEngine::DirectModel => ConversationDriver::Native,
                        AgentEngine::ExternalAgent => ConversationDriver::ExternalHarness,
                    }
                );
            });
        }
    });
}

/// A conversation as the pane may hold it before its next prompt.
#[derive(Debug, Clone, Copy)]
enum State {
    Unanswered,
    AnsweredByTheHarness,
    AnsweredByTheExternalAgentInThisSession,
    LinkedToAnExternalSession,
}

impl State {
    const ALL: [Self; 4] = [
        Self::Unanswered,
        Self::AnsweredByTheHarness,
        Self::AnsweredByTheExternalAgentInThisSession,
        Self::LinkedToAnExternalSession,
    ];

    fn pinned(self) -> Option<AgentEngine> {
        match self {
            Self::Unanswered => None,
            Self::AnsweredByTheHarness => Some(AgentEngine::DirectModel),
            Self::AnsweredByTheExternalAgentInThisSession | Self::LinkedToAnExternalSession => {
                Some(AgentEngine::ExternalAgent)
            }
        }
    }

    fn open_in(self, app: &mut App, pane: &Pane) -> AIConversationId {
        let mut conversation = AIConversation::with_driver(match self {
            Self::AnsweredByTheExternalAgentInThisSession => ConversationDriver::ExternalHarness,
            Self::Unanswered | Self::AnsweredByTheHarness | Self::LinkedToAnExternalSession => {
                ConversationDriver::Native
            }
        });
        match self {
            Self::Unanswered => {}
            Self::AnsweredByTheHarness => {
                conversation.set_server_conversation_token(HARNESS_TOKEN.to_owned());
            }
            Self::AnsweredByTheExternalAgentInThisSession | Self::LinkedToAnExternalSession => {
                conversation.set_server_conversation_token(PLAIN_TOKEN.to_owned());
            }
        }
        let id = pane.open(app, conversation);
        if let Self::LinkedToAnExternalSession = self {
            pane.save_link(id);
        }
        id
    }
}

#[test]
fn a_follow_up_goes_to_the_engine_its_conversation_is_pinned_to() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        for setting in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, setting);
            for state in State::ALL {
                let id = state.open_in(&mut app, &pane);
                pane.prompt(&mut app, id, "again");
                let engine = state.pinned().unwrap_or(setting);
                assert_eq!(
                    card_of_turn(&app, id, 1).await,
                    expected_card(engine),
                    "{state:?} under {setting:?}"
                );
                if let State::AnsweredByTheHarness = state {
                    assert_eq!(
                        app.read(|ctx| token(id, ctx)).as_deref(),
                        Some(HARNESS_TOKEN)
                    );
                }
            }
        }
    });
}

#[test]
fn after_the_no_endpoint_card_the_conversation_goes_to_the_engine_set_next() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        for next_engine in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, AgentEngine::DirectModel);
            let id = pane.prompt_new_conversation(&mut app, "first");
            assert_eq!(card_of_turn(&app, id, 1).await, NO_ENDPOINT_CARD);
            let (root, first_token) = app.read(|ctx| (root_task(id, ctx), token(id, ctx)));
            let first_token = first_token.expect("the harness gave the conversation a token");
            assert!(
                !sublight_harness::is_harness_conversation(&first_token),
                "the card leaves the conversation unpinned"
            );

            set_engine(&mut app, next_engine);
            pane.prompt(&mut app, id, "second");
            assert_eq!(
                card_of_turn(&app, id, 2).await,
                expected_card(next_engine),
                "{next_engine:?}"
            );
            app.read(|ctx| {
                assert_eq!(root_task(id, ctx), root, "{next_engine:?}");
                assert_eq!(task_count(id, ctx), 1, "{next_engine:?}: one root task");
                assert_eq!(
                    transcript(id, ctx),
                    ["user: first", "user: second"],
                    "{next_engine:?}"
                );
            });
        }
    });
}

#[test]
fn an_external_conversation_that_failed_before_its_link_stays_external_until_restored() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let id = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, id, 1).await, EXTERNAL_AGENT_CARD);
        assert!(!SessionLinks::at(pane.links.path().to_owned()).has_link(id));

        set_engine(&mut app, AgentEngine::DirectModel);
        pane.prompt(&mut app, id, "second");
        assert_eq!(card_of_turn(&app, id, 2).await, EXTERNAL_AGENT_CARD);

        // A restored conversation is driven natively; the driver is not saved.
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, _| {
                history.set_driver_for_conversation(id, ConversationDriver::Native);
            });
        });
        pane.prompt(&mut app, id, "third");
        assert_eq!(card_of_turn(&app, id, 3).await, NO_ENDPOINT_CARD);
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(
                transcript(id, ctx),
                ["user: first", "user: second", "user: third"]
            );
        });
    });
}

/// The user query of the conversation's latest exchange, and whether it was sent as a question
/// about a running command.
fn latest_query(id: AIConversationId, ctx: &AppContext) -> (String, bool) {
    let exchange = conversation(id, ctx)
        .latest_exchange()
        .expect("the prompt opened an exchange");
    match exchange.input.as_slice() {
        [
            AIAgentInput::UserQuery {
                query,
                running_command,
                ..
            },
        ] => (query.clone(), running_command.is_some()),
        other => panic!("expected one user query, got {other:?}"),
    }
}

/// Offline, a prompt sent while a command of the user's runs asks about the command where the
/// harness answers, and reaches the external agent as a plain prompt. Measured: the harness refuses
/// the question for want of an endpoint, and the client keeps no exchange for it, so the refusal's
/// card is not kept either.
#[test]
fn a_prompt_sent_offline_while_a_command_runs_asks_about_it_only_where_the_harness_answers() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        pane.harness.update_controller(&mut app, |controller, _| {
            controller
                .terminal_model
                .lock()
                .simulate_long_running_block("npm run dev", "listening on 3000");
        });

        set_engine(&mut app, AgentEngine::DirectModel);
        let asked = pane.prompt_new_conversation(&mut app, "what is it doing");
        app.read(|ctx| {
            assert_eq!(
                latest_query(asked, ctx),
                ("what is it doing".to_owned(), true)
            );
        });
        wait_until(&app, "the question's turn ends in an error", |ctx| {
            conversation(asked, ctx).status() == &ConversationStatus::Error
        })
        .await;
        app.read(|ctx| {
            assert_eq!(conversation(asked, ctx).all_exchanges().len(), 0);
            assert_eq!(cards(asked, ctx), Vec::<String>::new());
        });

        set_engine(&mut app, AgentEngine::ExternalAgent);
        let plain = pane.prompt_new_conversation(&mut app, "and now");
        app.read(|ctx| {
            assert_eq!(latest_query(plain, ctx), ("and now".to_owned(), false));
            assert_eq!(task_count(plain, ctx), 1, "no subtask for the command");
        });
        assert_eq!(card_of_turn(&app, plain, 1).await, EXTERNAL_AGENT_CARD);
    });
}

#[test]
fn passive_requests_are_refused_offline_under_either_engine() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        for engine in [AgentEngine::DirectModel, AgentEngine::ExternalAgent] {
            set_engine(&mut app, engine);
            let result = pane.harness.update_controller(&mut app, |controller, ctx| {
                controller.send_unit_test_suggestions_request(
                    "block output".to_owned(),
                    PassiveSuggestionTrigger::FilesChanged,
                    ctx,
                )
            });
            let error = result.expect_err("the passive request is refused");
            assert_eq!(error.to_string(), PASSIVE_REFUSAL, "{engine:?}");
        }
    });
}

/// A Chat Completions stream event adding `text` to the answer.
fn chat_delta(text: &str) -> Vec<u8> {
    let payload = serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": text } }] });
    format!("data: {payload}\n\n").into_bytes()
}

/// A Chat Completions stream answering `text`.
fn chat_answer(text: &str) -> Vec<u8> {
    let finish =
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] });
    [chat_delta(text), format!("data: {finish}\n\n").into_bytes()].concat()
}

/// A model endpoint whose first answer streams `Partial` and stays open, as a slow model's does,
/// until the client hangs up, which the returned flag records. Its later answers are `Done`.
/// Also returns the number of calls it took.
fn hanging_endpoint(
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
                return body.write_all(&chat_answer("Done"));
            }
            body.write_all(&chat_delta("Partial"))?;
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

/// A model endpoint whose first answer streams `One`, then finishes when the returned sender sends
/// or is dropped. Its later answers are `Two`. Also returns the number of calls it took.
fn held_endpoint(
    endpoint: &mut mockito::Server,
) -> (mockito::Mock, Arc<AtomicUsize>, mpsc::Sender<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let counted = calls.clone();
    let mock = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_chunked_body(move |body| {
            if counted.fetch_add(1, Ordering::SeqCst) > 0 {
                return body.write_all(&chat_answer("Two"));
            }
            body.write_all(&chat_delta("One"))?;
            let _ = released.lock().unwrap().recv();
            body.write_all(&chat_answer(""))
        })
        .create();
    (mock, calls, release)
}

#[test]
fn the_harness_answers_through_the_entry_points_and_refuses_compact_with_a_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                chat_answer(&format!("Answer {}", bodies.len()))
            })
            .create();
        let pane = Pane::new(&mut app);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        let id = pane.prompt_new_conversation(&mut app, "say hello");
        wait_until(&app, "the first turn is answered", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        let root = app.read(|ctx| {
            let token = token(id, ctx).expect("the harness gave the conversation a token");
            assert!(sublight_harness::is_harness_conversation(&token));
            assert_eq!(transcript(id, ctx), ["user: say hello", "agent: Answer 1"]);
            root_task(id, ctx)
        });

        pane.prompt(&mut app, id, "again");
        wait_until(&app, "the follow-up is answered", |ctx| {
            conversation(id, ctx).exchange_count() == 2
                && conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(root_task(id, ctx), root);
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(
                transcript(id, ctx),
                [
                    "user: say hello",
                    "agent: Answer 1",
                    "user: again",
                    "agent: Answer 2"
                ]
            );
        });
        {
            let bodies = bodies.lock().unwrap();
            let [first, second] = bodies.as_slice() else {
                panic!("expected two model calls, got {}", bodies.len());
            };
            let first = first["messages"].as_array().unwrap();
            let second = second["messages"].as_array().unwrap();
            assert!(
                second.starts_with(first),
                "the follow-up's model input extends the first:\n{first:#?}\n{second:#?}"
            );
        }

        pane.prompt(&mut app, id, "/compact");
        let surface = pane.harness.terminal_id();
        wait_until(&app, "the summary request ends with a card", |ctx| {
            BlocklistAIHistoryModel::as_ref(ctx)
                .active_conversation_id(surface)
                .is_some_and(|active| card(active, ctx).as_deref() == Some(UNSUPPORTED_CARD))
        })
        .await;
        assert_eq!(
            bodies.lock().unwrap().len(),
            2,
            "the endpoint is not called"
        );
    });
}

#[test]
fn stop_drops_the_harness_turn_and_its_connection_and_the_next_prompt_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, hung_up) = hanging_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        let id = pane.prompt_new_conversation(&mut app, "take your time");
        wait_until(&app, "the first words arrive", |ctx| {
            transcript(id, ctx).contains(&"agent: Partial".to_owned())
        })
        .await;
        pane.press_stop(&mut app);
        wait_until(&app, "the turn is cancelled", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the endpoint sees the connection close", |_| {
            hung_up.load(Ordering::SeqCst)
        })
        .await;

        pane.prompt(&mut app, id, "go on");
        wait_until(&app, "the follow-up is answered", |ctx| {
            conversation(id, ctx).exchange_count() == 2
                && conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(
                transcript(id, ctx).last().map(String::as_str),
                Some("agent: Done")
            );
        });
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn a_prompt_queued_during_a_harness_turn_is_sent_when_the_turn_ends() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, release) = held_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        let id = pane.prompt_new_conversation(&mut app, "first");
        wait_until(&app, "the first turn is under way", |ctx| {
            transcript(id, ctx).contains(&"agent: One".to_owned())
        })
        .await;
        app.update(|ctx| {
            QueuedQueryModel::handle(ctx).update(ctx, |queue, ctx| {
                queue.append(
                    id,
                    QueuedQuery::new("second".to_owned(), QueuedQueryOrigin::AutoQueueToggle),
                    ctx,
                );
            });
        });
        release.send(()).unwrap();

        wait_until(&app, "the queued prompt is answered", |ctx| {
            conversation(id, ctx).exchange_count() == 2
                && conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                transcript(id, ctx),
                ["user: first", "agent: One", "user: second", "agent: Two"]
            );
            assert!(QueuedQueryModel::as_ref(ctx).queue(id).is_empty());
        });
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn retry_on_the_no_endpoint_card_goes_to_the_external_agent_once_it_is_set() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let id = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, id, 1).await, NO_ENDPOINT_CARD);

        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.click_retry(&mut app, id, 1);
        assert_eq!(card_of_turn(&app, id, 2).await, EXTERNAL_AGENT_CARD);
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(transcript(id, ctx), ["user: first", "user: first"]);
        });
    });
}

/// The address of a model endpoint on loopback where nothing accepts connections.
fn refusing_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{address}/v1")
}

#[test]
fn retry_after_a_turn_that_never_reached_the_endpoint_goes_to_the_external_agent_once_it_is_set() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        add_endpoint(&mut app, &pane, refusing_endpoint());
        let id = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, id, 1).await, UNREACHABLE_CARD);

        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.click_retry(&mut app, id, 1);
        assert_eq!(card_of_turn(&app, id, 2).await, EXTERNAL_AGENT_CARD);
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(transcript(id, ctx), ["user: first", "user: first"]);
        });
    });
}

/// Accepts one HTTP request and holds the socket open without writing response headers until
/// dropped.
struct SilentEndpoint {
    addr: SocketAddr,
    connected: Arc<AtomicBool>,
    release: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl SilentEndpoint {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let connected = Arc::new(AtomicBool::new(false));
        let (release, released) = mpsc::channel();
        let seen = connected.clone();
        let thread = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut byte = [0u8; 1];
            if stream.read(&mut byte).unwrap_or(0) > 0 {
                seen.store(true, Ordering::SeqCst);
                let _ = released.recv();
            }
        });
        Self {
            addr,
            connected,
            release: Some(release),
            thread: Some(thread),
        }
    }

    fn url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

impl Drop for SilentEndpoint {
    fn drop(&mut self) {
        self.release.take();
        if !self.connected() {
            let _ = TcpStream::connect(self.addr);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn stopping_before_response_headers_leaves_the_conversation_for_the_engine_set_next() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let silent = SilentEndpoint::start();
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        add_endpoint(&mut app, &pane, silent.url());

        let id = pane.prompt_new_conversation(&mut app, "first");
        wait_until(&app, "the request reaches the endpoint", |ctx| {
            silent.connected() && token(id, ctx).is_some()
        })
        .await;
        pane.press_stop(&mut app);
        wait_until(&app, "the turn is cancelled", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            let opening = token(id, ctx).expect("the opening StreamInit set a token");
            assert!(!sublight_harness::is_harness_conversation(&opening));
        });

        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.prompt(&mut app, id, "second");
        assert_eq!(card_of_turn(&app, id, 2).await, EXTERNAL_AGENT_CARD);
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(transcript(id, ctx), ["user: first", "user: second"]);
        });
    });
}

#[test]
fn a_conversation_the_endpoint_answered_stays_with_the_harness_when_the_setting_changes() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let refused_once = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_status(401)
            .with_body("{}")
            .expect(1)
            .create();
        let _answered = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body(chat_answer("Answer"))
            .create();
        let pane = Pane::new(&mut app);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        set_engine(&mut app, AgentEngine::DirectModel);
        let refused = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, refused, 1).await, KEY_NEEDED_CARD);
        refused_once.assert();
        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.click_retry(&mut app, refused, 1);
        wait_until(&app, "the retried turn is answered", |ctx| {
            conversation(refused, ctx).exchange_count() == 2
                && conversation(refused, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(transcript(refused, ctx), ["user: first", "agent: Answer"]);
        });

        set_engine(&mut app, AgentEngine::DirectModel);
        let answered = pane.prompt_new_conversation(&mut app, "hello");
        wait_until(&app, "the first turn is answered", |ctx| {
            conversation(answered, ctx).status() == &ConversationStatus::Success
        })
        .await;
        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.prompt(&mut app, answered, "again");
        wait_until(&app, "the follow-up is answered", |ctx| {
            conversation(answered, ctx).exchange_count() == 2
                && conversation(answered, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                transcript(answered, ctx),
                [
                    "user: hello",
                    "agent: Answer",
                    "user: again",
                    "agent: Answer"
                ]
            );
        });
    });
}

#[test]
fn resuming_an_external_conversation_with_no_unanswered_prompt_ends_with_a_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        let id = State::AnsweredByTheExternalAgentInThisSession.open_in(&mut app, &pane);
        pane.harness.update_controller(&mut app, |controller, ctx| {
            controller.resume_conversation(id, Vec::new(), ctx);
        });
        assert_eq!(card_of_turn(&app, id, 1).await, NOTHING_TO_RETRY_CARD);
        app.read(|ctx| assert_eq!(transcript(id, ctx), Vec::<String>::new()));
    });
}

#[test]
fn retry_on_the_card_of_an_earlier_turn_does_nothing() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, release) = held_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let id = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, id, 1).await, NO_ENDPOINT_CARD);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        pane.prompt(&mut app, id, "second");
        wait_until(&app, "the second turn is under way", |ctx| {
            transcript(id, ctx).contains(&"agent: One".to_owned())
        })
        .await;
        pane.click_retry(&mut app, id, 1);
        app.read(|ctx| assert_eq!(conversation(id, ctx).exchange_count(), 2));

        release.send(()).unwrap();
        wait_until(&app, "the second turn is answered", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        pane.click_retry(&mut app, id, 1);
        app.read(|ctx| {
            assert_eq!(conversation(id, ctx).exchange_count(), 2);
            assert_eq!(conversation(id, ctx).status(), &ConversationStatus::Success);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn a_second_click_on_retry_does_not_send_the_turn_again() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, release) = held_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let id = pane.prompt_new_conversation(&mut app, "first");
        assert_eq!(card_of_turn(&app, id, 1).await, NO_ENDPOINT_CARD);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));

        pane.click_retry(&mut app, id, 1);
        pane.click_retry(&mut app, id, 1);
        release.send(()).unwrap();
        wait_until(&app, "the retried turn is answered", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(conversation(id, ctx).exchange_count(), 2);
            assert_eq!(transcript(id, ctx), ["user: first", "agent: One"]);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn a_new_conversation_on_the_external_agent_ends_the_panes_harness_turn() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, hung_up) = hanging_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));
        let first = pane.prompt_new_conversation(&mut app, "take your time");
        wait_until(&app, "the first words arrive", |ctx| {
            transcript(first, ctx).contains(&"agent: Partial".to_owned())
        })
        .await;

        set_engine(&mut app, AgentEngine::ExternalAgent);
        let second = pane.prompt_new_conversation(&mut app, "something else");
        assert_ne!(second, first);
        assert_eq!(card_of_turn(&app, second, 1).await, EXTERNAL_AGENT_CARD);
        wait_until(&app, "the harness turn is cancelled", |ctx| {
            conversation(first, ctx).status() == &ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the endpoint sees the connection close", |_| {
            hung_up.load(Ordering::SeqCst)
        })
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn a_follow_up_to_the_external_agent_ends_the_harness_turn_still_opening() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let id = pane.prompt_new_conversation(&mut app, "first");
        // The harness's opening events have not reached the conversation yet.
        set_engine(&mut app, AgentEngine::ExternalAgent);
        pane.prompt(&mut app, id, "second");

        assert_eq!(card_of_turn(&app, id, 2).await, EXTERNAL_AGENT_CARD);
        let controller = pane.harness.controller(&app);
        wait_until(&app, "the harness turn is over", |ctx| {
            !controller
                .as_ref(ctx)
                .in_flight_response_streams
                .has_active_stream_for_conversation(id, ctx)
        })
        .await;
        app.read(|ctx| {
            assert_eq!(task_count(id, ctx), 1);
            assert_eq!(transcript(id, ctx), ["user: second"]);
            assert_eq!(card(id, ctx).as_deref(), Some(EXTERNAL_AGENT_CARD));
            assert!(
                token(id, ctx)
                    .is_none_or(|token| !sublight_harness::is_harness_conversation(&token))
            );
        });
    });
}

#[test]
fn opening_a_conversation_in_another_pane_mid_turn_ends_the_first_panes_harness_turn() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (_chat, calls, hung_up) = hanging_endpoint(&mut endpoint);
        let pane = Pane::new(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        add_endpoint(&mut app, &pane, format!("{}/v1", endpoint.url()));
        let id = pane.prompt_new_conversation(&mut app, "take your time");
        wait_until(&app, "the first words arrive", |ctx| {
            transcript(id, ctx).contains(&"agent: Partial".to_owned())
        })
        .await;

        let other = pane.another(&mut app);
        let opened = app.read(|ctx| conversation(id, ctx).clone());
        other.open(&mut app, opened);
        wait_until(&app, "the first pane's turn is cancelled", |ctx| {
            conversation(id, ctx).status() == &ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the endpoint sees the connection close", |_| {
            hung_up.load(Ordering::SeqCst)
        })
        .await;

        other.prompt(&mut app, id, "go on");
        wait_until(&app, "the other pane's follow-up is answered", |ctx| {
            conversation(id, ctx).exchange_count() == 2
                && conversation(id, ctx).status() == &ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                transcript(id, ctx).last().map(String::as_str),
                Some("agent: Done")
            );
        });
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    });
}
