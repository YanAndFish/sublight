use std::iter;
use std::sync::{Arc, Mutex};

use api::request::input::Type as InputType;
use api::request::input::user_inputs::user_input::Input as UserInputKind;
use api::request::settings::custom_model_providers::{
    CustomEndpointSchema, CustomModel, CustomModelProvider,
};
use api::response_event::stream_finished::Reason;
use api::response_event::{StreamFinished, Type as EventType};
use futures::StreamExt as _;
use futures::channel::oneshot;
use futures::executor::block_on;
use warp_core::channel::ChannelState;
use warp_core::offline::override_offline;

use super::*;
use crate::ai::agent::api::{RequestParams, generate_multi_agent_output};
use crate::ai::agent::{AIAgentContext, AIAgentInput, UserQueryMode};
use crate::ai::block_context::BlockContext;
use crate::ai::llms::LLMId;
use crate::server::server_api::ServerApiProvider;
use crate::server::team_scope::RequestTeamScope;
use crate::settings::CustomSecretRegex;
use crate::settings::offline_secret_redaction::default_custom_secret_regex_list;
use crate::terminal::model::set_user_and_enterprise_secret_regexes;
use crate::workspaces::user_workspaces::TeamlessScopeForTest;

const SELECTED_KEY: &str = "sk-fake-selected-endpoint-key";
const OTHER_KEY: &str = "sk-fake-other-endpoint-key";
const PROVIDER_KEY: &str = "sk-fake-provider-key";
const SELECTED_MODEL: &str = "00000000-0000-4000-8000-00000000c0de";
const OTHER_MODEL: &str = "00000000-0000-4000-8000-00000000b0b0";
/// Never contacted: the tests that use it read only the events that precede the model call.
const UNCONTACTED_URL: &str = "http://127.0.0.1:9/v1";

fn provider(base_url: &str, api_key: &str, config_key: &str) -> CustomModelProvider {
    CustomModelProvider {
        base_url: base_url.to_owned(),
        api_key: api_key.to_owned(),
        models: vec![CustomModel {
            slug: "fake-model".to_owned(),
            config_key: config_key.to_owned(),
            reasoning_effort: String::new(),
        }],
        schema: CustomEndpointSchema::OpenaiChatCompletions as i32,
    }
}

fn request(input: Option<InputType>, providers: Vec<CustomModelProvider>) -> api::Request {
    api::Request {
        input: input.map(|r#type| api::request::Input {
            context: None,
            r#type: Some(r#type),
        }),
        settings: Some(api::request::Settings {
            model_config: Some(api::request::settings::ModelConfig {
                base: SELECTED_MODEL.to_owned(),
                ..Default::default()
            }),
            api_keys: Some(api::request::settings::ApiKeys {
                openai: PROVIDER_KEY.to_owned(),
                ..Default::default()
            }),
            custom_model_providers: (!providers.is_empty())
                .then_some(api::request::settings::CustomModelProviders { providers }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn user_inputs(input: UserInputKind) -> InputType {
    InputType::UserInputs(api::request::input::UserInputs {
        inputs: vec![api::request::input::user_inputs::UserInput { input: Some(input) }],
    })
}

fn user_query(query: &str) -> InputType {
    user_inputs(UserInputKind::UserQuery(api::request::input::UserQuery {
        query: query.to_owned(),
        ..Default::default()
    }))
}

/// One request input of every kind the protocol has, and none.
#[allow(deprecated)]
fn every_input_kind() -> Vec<Option<InputType>> {
    vec![
        None,
        Some(user_query("hello")),
        Some(user_inputs(UserInputKind::ToolCallResult(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::CliAgentUserQuery(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::MessagesReceivedFromAgents(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::EventsFromAgents(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::PassiveSuggestionResult(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::OrchestrationConfigUpdate(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::ConversationHandoff(
            Default::default(),
        ))),
        Some(user_inputs(UserInputKind::AgentWake(Default::default()))),
        Some(InputType::ResumeConversation(Default::default())),
        Some(InputType::QueryWithCannedResponse(Default::default())),
        Some(InputType::AutoCodeDiffQuery(Default::default())),
        Some(InputType::InitProjectRules(Default::default())),
        Some(InputType::GeneratePassiveSuggestions(Default::default())),
        Some(InputType::CreateNewProject(Default::default())),
        Some(InputType::CloneRepository(Default::default())),
        Some(InputType::CodeReview(Default::default())),
        Some(InputType::SummarizeConversation(Default::default())),
        Some(InputType::CreateEnvironment(Default::default())),
        Some(InputType::FetchReviewComments(Default::default())),
        Some(InputType::StartFromAmbientRunPrompt(Default::default())),
        Some(InputType::InvokeSkill(Default::default())),
        Some(InputType::UserQuery(Default::default())),
        Some(InputType::ToolCallResult(Default::default())),
    ]
}

fn is_init(event: Option<&api::ResponseEvent>) -> bool {
    matches!(
        event,
        Some(api::ResponseEvent {
            r#type: Some(EventType::Init(_))
        })
    )
}

fn is_done(event: Option<&api::ResponseEvent>) -> bool {
    matches!(
        event,
        Some(api::ResponseEvent {
            r#type: Some(EventType::Finished(StreamFinished {
                reason: Some(Reason::Done(_)),
                ..
            }))
        })
    )
}

#[test]
fn offline_every_request_is_answered_in_process() {
    let _offline = override_offline(true);
    let provider_sets = [
        Vec::new(),
        vec![provider(UNCONTACTED_URL, SELECTED_KEY, SELECTED_MODEL)],
    ];
    for providers in provider_sets {
        for input in every_input_kind() {
            let described = format!("{input:?} with {} provider(s)", providers.len());
            let Route::Local(mut events) = route(request(input, providers.clone())) else {
                panic!("{described} was routed to the server");
            };
            assert!(
                is_init(block_on(events.next()).as_ref()),
                "{described} opens a harness stream"
            );
        }
    }
}

#[test]
fn online_a_request_goes_to_the_server_unchanged() {
    let _online = override_offline(false);
    let sent = request(
        Some(user_query("hello")),
        vec![provider(UNCONTACTED_URL, SELECTED_KEY, SELECTED_MODEL)],
    );
    let Route::Server(routed) = route(sent.clone()) else {
        panic!("an online request was answered in process");
    };
    assert_eq!(*routed, sent);
}

/// What a model endpoint received.
struct Call {
    path: String,
    authorization: Vec<String>,
    /// The request's headers and body, for looking for keys.
    everything: String,
}

/// A Chat Completions stream answering `text`.
fn answer(text: &str) -> Vec<u8> {
    let payloads = [
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": text } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }),
    ];
    payloads
        .iter()
        .map(|payload| format!("data: {payload}\n\n"))
        .chain(["data: [DONE]\n\n".to_owned()])
        .collect::<String>()
        .into_bytes()
}

#[test]
fn offline_only_the_selected_endpoint_is_called_and_only_with_its_own_key() {
    let _offline = override_offline(true);
    let mut endpoints = mockito::Server::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let _endpoint = endpoints
        .mock("POST", mockito::Matcher::Any)
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            recorded.lock().unwrap().push(Call {
                path: request.path().to_owned(),
                authorization: request
                    .header("authorization")
                    .iter()
                    .map(|value| value.to_str().unwrap().to_owned())
                    .collect(),
                everything: format!(
                    "{:?} {}",
                    request.headers(),
                    request.utf8_lossy_body().unwrap()
                ),
            });
            answer("Hello")
        })
        .create();
    let sent = request(
        Some(user_query("hello")),
        vec![
            provider(
                &format!("{}/other/v1", endpoints.url()),
                OTHER_KEY,
                OTHER_MODEL,
            ),
            provider(
                &format!("{}/selected/v1", endpoints.url()),
                SELECTED_KEY,
                SELECTED_MODEL,
            ),
        ],
    );

    let Route::Local(events) = route(sent) else {
        panic!("an offline request was routed to the server");
    };
    let events = block_on(events.collect::<Vec<_>>());
    assert!(is_done(events.last()), "{events:?}");

    let calls = calls.lock().unwrap();
    let [call] = calls.as_slice() else {
        panic!("expected one call, got {}", calls.len());
    };
    assert_eq!(call.path, "/selected/v1/chat/completions");
    assert_eq!(call.authorization, [format!("Bearer {SELECTED_KEY}")]);
    for key in [OTHER_KEY, PROVIDER_KEY] {
        assert!(!call.everything.contains(key), "{key} was sent");
    }
}

fn user_query_input(query: &str) -> AIAgentInput {
    AIAgentInput::UserQuery {
        query: query.to_owned(),
        context: Default::default(),
        static_query_type: None,
        referenced_attachments: Default::default(),
        user_query_mode: UserQueryMode::default(),
        running_command: None,
        intended_agent: None,
        base: None,
    }
}

/// Collects what the agent request path streams for a user query that names no endpoint.
fn request_path_events() -> Vec<Result<api::ResponseEvent, String>> {
    let mut params = RequestParams::new_for_test();
    params.input = vec![user_query_input("hello")];
    request_path_events_for(params)
}

fn request_path_events_for(params: RequestParams) -> Vec<Result<api::ResponseEvent, String>> {
    let (_cancel, cancellation_rx) = oneshot::channel();
    block_on(async {
        generate_multi_agent_output(
            ServerApiProvider::new_for_test().get(),
            params,
            RequestTeamScope::from_scope(&TeamlessScopeForTest),
            cancellation_rx,
        )
        .await
        .expect("the request converts")
        .map(|event| event.map_err(|error| format!("{error:?}")))
        .collect()
        .await
    })
}

/// The server is the mock that tests route server requests to; the online request shows that it
/// sees the request path's calls.
#[test]
fn the_request_path_calls_the_server_online_and_answers_in_process_offline() {
    let server_calls = ChannelState::mock_server()
        .mock("POST", "/ai/multi-agent")
        .with_status(500)
        .expect(1)
        .create();

    {
        let _online = override_offline(false);
        request_path_events();
    }
    let events = {
        let _offline = override_offline(true);
        request_path_events()
    };

    server_calls.assert();
    let events = events
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .expect("the harness reports failures in its events");
    assert!(is_init(events.first()), "{events:?}");
    assert!(
        matches!(
            events.last(),
            Some(api::ResponseEvent {
                r#type: Some(EventType::Finished(_))
            })
        ),
        "{events:?}"
    );
}

fn query_with_command_output(query: &str, command: &str, output: &str) -> AIAgentInput {
    let block = BlockContext {
        id: "block-with-a-key".to_owned().into(),
        index: 0.into(),
        command: command.to_owned(),
        output: output.to_owned(),
        exit_code: 0.into(),
        is_auto_attached: true,
        started_ts: None,
        finished_ts: None,
        pwd: None,
        shell: None,
        username: None,
        hostname: None,
        git_branch: None,
        os: None,
        session_id: None,
    };
    AIAgentInput::UserQuery {
        query: query.to_owned(),
        context: Arc::from([AIAgentContext::Block(Box::new(block))]),
        static_query_type: None,
        referenced_attachments: Default::default(),
        user_query_mode: UserQueryMode::default(),
        running_command: None,
        intended_agent: None,
        base: None,
    }
}

/// Redaction runs before the request reaches the harness, so the body the endpoint gets is the
/// redacted one. The offline defaults are tested in `crate::settings::offline_secret_redaction`.
#[test]
fn offline_a_key_in_attached_command_output_reaches_the_endpoint_masked() {
    const FAKE_SECRET: &str = "sk-fake-attached-output-key";
    let _offline = override_offline(true);
    let patterns = default_custom_secret_regex_list();
    set_user_and_enterprise_secret_regexes(
        patterns.iter().map(CustomSecretRegex::pattern),
        iter::empty(),
    );
    let mut endpoint = mockito::Server::new();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = bodies.clone();
    let _endpoint = endpoint
        .mock("POST", mockito::Matcher::Any)
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            recorded
                .lock()
                .unwrap()
                .push(request.utf8_lossy_body().unwrap().into_owned());
            answer("Hello")
        })
        .create();
    let mut params = RequestParams::new_for_test();
    params.set_should_redact_secrets_for_test(true);
    params.model = LLMId::from(SELECTED_MODEL);
    params.custom_model_providers = Some(api::request::settings::CustomModelProviders {
        providers: vec![provider(
            &format!("{}/v1", endpoint.url()),
            SELECTED_KEY,
            SELECTED_MODEL,
        )],
    });
    params.input = vec![query_with_command_output(
        "what is in .env?",
        "cat .env",
        &format!("OPENAI_API_KEY={FAKE_SECRET}\nHOST=10.0.0.1"),
    )];

    let events = request_path_events_for(params);

    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(event) if is_done(Some(event)))),
        "{events:?}"
    );
    let bodies = bodies.lock().unwrap();
    let [body] = bodies.as_slice() else {
        panic!("expected one call, got {}", bodies.len());
    };
    assert!(
        body.contains("HOST=10.0.0.1"),
        "the output was not sent: {body}"
    );
    assert!(!body.contains(FAKE_SECRET), "the key was sent: {body}");
}
