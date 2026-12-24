//! Test doubles for the harness environment, request builders, and a small model of the client that
//! applies response events the way the client's task store does.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, SystemTime};

use api::client_action::Action;
use api::message::Message as Kind;
use api::message::tool_call::Tool;
use api::request::settings::custom_model_providers::{
    CustomEndpointSchema, CustomModel, CustomModelProvider,
};
use api::response_event::stream_finished::{ChatGptSubscriptionError, Reason};
use api::response_event::{StreamFinished, StreamInit, Type};
use async_trait::async_trait;
use bytes::Bytes;
use field_mask::FieldMaskOperation;
use futures::executor::block_on;
use futures::{Stream, StreamExt as _, stream};
use instant::Instant;
use prost::Message as _;
use serde_json::Value;
use warp_multi_agent_api as api;

use crate::endpoint::{Endpoints, take_selected};
use crate::server_data::{CliMode, ModelCall, ServerData};
use crate::{
    Clock, CommandSplitter, HarnessEnv, HttpRequest, HttpResponse, IdSource, Transport,
    TransportError, tool_results,
};

static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct CapturingLogger;

impl log::Log for CapturingLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        LOGGED
            .lock()
            .unwrap()
            .push(format!("{} {}", record.level(), record.args()));
    }

    fn flush(&self) {}
}

/// Records every log line from now on, at every level. Lines from tests that run concurrently in
/// the same process are recorded too.
pub(crate) fn capture_logs() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&CapturingLogger).expect("harness tests install no other logger");
        log::set_max_level(log::LevelFilter::Trace);
    });
}

pub(crate) fn logged_lines() -> Vec<String> {
    LOGGED.lock().unwrap().clone()
}

pub(crate) const BASE_URL: &str = "http://127.0.0.1:8123/v1";
pub(crate) const MODEL: &str = "test-model";
pub(crate) const CONFIG_KEY: &str = "config-key-1";
pub(crate) const PRODUCT: &str = "TestProduct";
/// The body of a 400 that refuses an input as too long for the model's context.
pub(crate) const OVERFLOW: &str =
    r#"{"error":{"message":"too long","code":"context_length_exceeded"}}"#;

#[derive(Clone)]
pub(crate) enum Canned {
    Response {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<Result<Bytes, TransportError>>,
        /// How long the endpoint takes to send the headers, on the fake clock.
        after: Duration,
        /// Whether the body stays open after its last chunk instead of ending.
        hang: bool,
    },
    Error(TransportError),
    /// Never answers.
    Hang,
}

impl Canned {
    pub(crate) fn sse(payloads: &[Value]) -> Self {
        Self::ok(vec![Ok(sse_bytes(payloads))])
    }

    pub(crate) fn ok(body: Vec<Result<Bytes, TransportError>>) -> Self {
        Self::Response {
            status: 200,
            headers: Vec::new(),
            body,
            after: Duration::ZERO,
            hang: false,
        }
    }

    pub(crate) fn status(status: u16, body: &str) -> Self {
        Self::Response {
            status,
            headers: Vec::new(),
            body: vec![Ok(Bytes::from(body.to_owned()))],
            after: Duration::ZERO,
            hang: false,
        }
    }

    pub(crate) fn with_header(mut self, name: &str, value: &str) -> Self {
        if let Self::Response { headers, .. } = &mut self {
            headers.push((name.to_owned(), value.to_owned()));
        }
        self
    }

    pub(crate) fn after(mut self, delay: Duration) -> Self {
        if let Self::Response { after, .. } = &mut self {
            *after = delay;
        }
        self
    }

    pub(crate) fn hanging(mut self) -> Self {
        if let Self::Response { hang, .. } = &mut self {
            *hang = true;
        }
        self
    }
}

pub(crate) struct FakeTransport {
    canned: Mutex<VecDeque<Canned>>,
    clock: Arc<FakeClock>,
    requests: Mutex<Vec<HttpRequest>>,
    open_bodies: Arc<AtomicUsize>,
    dropped_bodies: Arc<AtomicUsize>,
    /// The longest body, in bytes, that is not refused as too long for the model's context.
    longest_body: AtomicUsize,
}

impl FakeTransport {
    pub(crate) fn new(canned: Vec<Canned>, clock: Arc<FakeClock>) -> Arc<Self> {
        Arc::new(Self {
            canned: Mutex::new(canned.into()),
            clock,
            requests: Mutex::default(),
            open_bodies: Arc::default(),
            dropped_bodies: Arc::default(),
            longest_body: AtomicUsize::new(usize::MAX),
        })
    }

    /// From now on, answers each request whose body is longer than `bytes` with a 400 that
    /// refuses it as too long for the model's context, without taking a canned response.
    pub(crate) fn refuse_over(&self, bytes: usize) {
        self.longest_body.store(bytes, Ordering::SeqCst);
    }

    pub(crate) fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// The JSON body of every request sent so far.
    pub(crate) fn bodies(&self) -> Vec<Value> {
        self.requests()
            .iter()
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect()
    }

    pub(crate) fn dropped_bodies(&self) -> usize {
        self.dropped_bodies.load(Ordering::SeqCst)
    }

    pub(crate) fn opened_bodies(&self) -> usize {
        self.open_bodies.load(Ordering::SeqCst)
    }
}

struct DropFlag(Arc<AtomicUsize>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Transport for FakeTransport {
    async fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let too_long = request.body.len() > self.longest_body.load(Ordering::SeqCst);
        self.requests.lock().unwrap().push(request);
        let canned = if too_long {
            Canned::status(400, OVERFLOW)
        } else {
            self.canned
                .lock()
                .unwrap()
                .pop_front()
                .expect("the test canned a response for every request")
        };
        match canned {
            Canned::Error(error) => Err(error),
            Canned::Hang => futures::future::pending().await,
            Canned::Response {
                status,
                headers,
                body,
                after,
                hang,
            } => {
                self.clock.advance(after);
                self.open_bodies.fetch_add(1, Ordering::SeqCst);
                let flag = DropFlag(self.dropped_bodies.clone());
                let chunks = stream::iter(body);
                let chunks = if hang {
                    chunks.chain(stream::pending()).boxed()
                } else {
                    chunks.boxed()
                };
                Ok(HttpResponse {
                    status,
                    headers,
                    body: chunks
                        .map(move |chunk| {
                            let _ = &flag;
                            chunk
                        })
                        .boxed(),
                })
            }
        }
    }
}

pub(crate) struct FakeClock {
    now: Mutex<SystemTime>,
    instant: Mutex<Instant>,
    wall_clock_stopped: AtomicBool,
    hold_sleeps: AtomicBool,
    sleeps: Mutex<Vec<Duration>>,
}

impl FakeClock {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)),
            instant: Mutex::new(Instant::now()),
            wall_clock_stopped: AtomicBool::new(false),
            hold_sleeps: AtomicBool::new(false),
            sleeps: Mutex::default(),
        })
    }

    /// Holds the wall clock where it is from now on, as if it were set back by every later
    /// advance.
    pub(crate) fn stop_wall_clock(&self) {
        self.wall_clock_stopped.store(true, Ordering::SeqCst);
    }

    pub(crate) fn set_back_wall_clock(&self, duration: Duration) {
        *self.now.lock().unwrap() -= duration;
    }

    /// Leaves later sleeps pending instead of advancing immediately, so callers can inspect or drop
    /// a stream while it is waiting.
    pub(crate) fn hold_sleeps(&self) {
        self.hold_sleeps.store(true, Ordering::SeqCst);
    }

    /// Every sleep that started, in order.
    pub(crate) fn sleeps(&self) -> Vec<Duration> {
        self.sleeps.lock().unwrap().clone()
    }

    pub(crate) fn advance(&self, duration: Duration) {
        *self.instant.lock().unwrap() += duration;
        if !self.wall_clock_stopped.load(Ordering::SeqCst) {
            *self.now.lock().unwrap() += duration;
        }
    }
}

#[async_trait]
impl Clock for FakeClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn instant(&self) -> Instant {
        *self.instant.lock().unwrap()
    }

    async fn sleep(&self, duration: Duration) {
        self.sleeps.lock().unwrap().push(duration);
        if self.hold_sleeps.load(Ordering::SeqCst) {
            futures::future::pending::<()>().await;
        }
        self.advance(duration);
    }
}

#[derive(Default)]
pub(crate) struct CountingIds(AtomicUsize);

impl CountingIds {
    /// Ids that no other source made this way returns, as a restarted app never mints one that a
    /// stored conversation holds.
    fn of_a_new_run() -> Self {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        Self(AtomicUsize::new(
            RUNS.fetch_add(1, Ordering::SeqCst) * 1_000_000,
        ))
    }
}

impl IdSource for CountingIds {
    fn new_id(&self) -> String {
        format!("id-{}", self.0.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

/// Finds a command in a line that holds a letter or a digit. The client's splitter finds none in
/// lines made only of separators, redirections and empty substitutions, such as `>{}` or `$(())`.
pub(crate) struct FakeSplitter;

impl CommandSplitter for FakeSplitter {
    fn finds_command(&self, command: &str) -> bool {
        command.chars().any(char::is_alphanumeric)
    }
}

pub(crate) struct Harness {
    pub(crate) transport: Arc<FakeTransport>,
    pub(crate) clock: Arc<FakeClock>,
    pub(crate) ids: Arc<CountingIds>,
    pub(crate) settings_url: Option<String>,
    pub(crate) auto_compact_tokens: Option<u32>,
}

impl Harness {
    pub(crate) fn new(canned: Vec<Canned>) -> Self {
        let clock = FakeClock::new();
        Self {
            transport: FakeTransport::new(canned, clock.clone()),
            clock,
            ids: Arc::new(CountingIds::of_a_new_run()),
            settings_url: Some("app://settings/models".to_owned()),
            auto_compact_tokens: None,
        }
    }

    pub(crate) fn env(&self) -> HarnessEnv {
        HarnessEnv {
            transport: self.transport.clone(),
            clock: self.clock.clone(),
            ids: self.ids.clone(),
            product_name: PRODUCT.to_owned(),
            user_agent: "test-agent/1.0".to_owned(),
            settings_url: self.settings_url.clone(),
            splitter: Arc::new(FakeSplitter),
            auto_compact_tokens: self.auto_compact_tokens,
        }
    }

    /// Runs `request` against the endpoint it selects and collects every event.
    pub(crate) fn run(&self, mut request: api::Request) -> Vec<api::ResponseEvent> {
        let endpoint = take_selected(&mut request).expect("the request selects an endpoint");
        self.run_with(request, endpoint)
    }

    pub(crate) fn run_with(
        &self,
        request: api::Request,
        endpoints: Endpoints,
    ) -> Vec<api::ResponseEvent> {
        collect(crate::run(request, endpoints, self.env()))
    }
}

pub(crate) fn collect(events: impl Stream<Item = api::ResponseEvent>) -> Vec<api::ResponseEvent> {
    block_on(events.collect())
}

pub(crate) fn sse_bytes(payloads: &[Value]) -> Bytes {
    let mut body = String::new();
    for payload in payloads {
        body.push_str(&format!("data: {payload}\n\n"));
    }
    Bytes::from(body)
}

pub(crate) fn text(content: &str) -> Value {
    serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": content } }] })
}

pub(crate) fn reasoning(field: &str, content: &str) -> Value {
    serde_json::json!({ "choices": [{ "index": 0, "delta": { field: content } }] })
}

pub(crate) fn finish(reason: &str) -> Value {
    serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })
}

pub(crate) fn usage(input: u64, output: u64) -> Value {
    serde_json::json!({
        "choices": [],
        "usage": { "prompt_tokens": input, "completion_tokens": output }
    })
}

/// One piece of a streamed tool call: `(index, id, name, arguments)`, where a `None` leaves the
/// member out.
pub(crate) type CallPiece<'a> = (
    Option<u64>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
);

/// The files a `ReadFiles` call asks for, each with its protocol ranges as `(start, end)`.
pub(crate) type FilesRead = Vec<(String, Vec<(u32, u32)>)>;

/// A chunk carrying pieces of tool calls.
pub(crate) fn call_pieces(pieces: &[CallPiece]) -> Value {
    let deltas: Vec<Value> = pieces
        .iter()
        .map(|(index, id, name, arguments)| {
            let mut delta = serde_json::json!({ "type": "function", "function": {} });
            if let Some(index) = index {
                delta["index"] = (*index).into();
            }
            if let Some(id) = id {
                delta["id"] = (*id).into();
            }
            if let Some(name) = name {
                delta["function"]["name"] = (*name).into();
            }
            if let Some(arguments) = arguments {
                delta["function"]["arguments"] = (*arguments).into();
            }
            delta
        })
        .collect();
    serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": deltas } }] })
}

/// A complete round that calls `read_files` once with `arguments`, sent in two pieces after the
/// text `before`.
pub(crate) fn read_files_round(id: &str, before: &str, arguments: &str) -> Canned {
    let (head, tail) = arguments.split_at(arguments.floor_char_boundary(arguments.len() / 2));
    Canned::sse(&[
        text(before),
        call_pieces(&[(Some(0), Some(id), Some("read_files"), Some(""))]),
        call_pieces(&[(Some(0), None, None, Some(head))]),
        call_pieces(&[(Some(0), None, None, Some(tail))]),
        finish("tool_calls"),
        usage(20, 5),
    ])
}

/// `request` with the client declaring `tools`.
pub(crate) fn declaring(mut request: api::Request, tools: &[api::ToolType]) -> api::Request {
    request.settings.get_or_insert_default().supported_tools =
        tools.iter().map(|tool| *tool as i32).collect();
    request
}

/// `request` with the client declaring `tools` for the CLI agent.
pub(crate) fn declaring_for_cli_agent(
    mut request: api::Request,
    tools: &[api::ToolType],
) -> api::Request {
    request
        .settings
        .get_or_insert_default()
        .supported_cli_agent_tools = tools.iter().map(|tool| *tool as i32).collect();
    request
}

/// The calls added by `AddMessagesToTask`, in order, with the model's own call each records.
pub(crate) fn added_calls(
    events: &[api::ResponseEvent],
) -> Vec<(&api::message::ToolCall, Option<ModelCall>)> {
    added_messages(events)
        .into_iter()
        .filter_map(|message| match &message.message {
            Some(api::message::Message::ToolCall(call)) => Some((
                call,
                ServerData::read(&message.server_message_data).model_call,
            )),
            _ => None,
        })
        .collect()
}

pub(crate) fn files_read(call: &api::message::ToolCall) -> FilesRead {
    let Some(api::message::tool_call::Tool::ReadFiles(read)) = &call.tool else {
        panic!("expected a ReadFiles call, got {:?}", call.tool);
    };
    read.files
        .iter()
        .map(|file| {
            (
                file.name.clone(),
                file.line_ranges
                    .iter()
                    .map(|range| (range.start, range.end))
                    .collect(),
            )
        })
        .collect()
}

/// A `ReadFiles` result as the client sends it: each `(path, content)` read whole.
pub(crate) fn read_files_result(
    tool_call_id: &str,
    files: &[(&str, &str)],
) -> api::request::input::user_inputs::user_input::Input {
    api::request::input::user_inputs::user_input::Input::ToolCallResult(
        api::request::input::ToolCallResult {
            tool_call_id: tool_call_id.to_owned(),
            result: Some(api::request::input::tool_call_result::Result::ReadFiles(
                api::ReadFilesResult {
                    result: Some(api::read_files_result::Result::AnyFilesSuccess(
                        api::read_files_result::AnyFilesSuccess {
                            files: files
                                .iter()
                                .map(|(path, content)| api::AnyFileContent {
                                    content: Some(api::any_file_content::Content::TextContent(
                                        api::FileContent {
                                            file_path: (*path).to_owned(),
                                            content: (*content).to_owned(),
                                            line_range: None,
                                        },
                                    )),
                                })
                                .collect(),
                            failed_reads: Vec::new(),
                        },
                    )),
                },
            )),
        },
    )
}

/// A complete, successful answer streaming `parts` as text.
pub(crate) fn answer(parts: &[&str]) -> Canned {
    let mut payloads: Vec<Value> = parts.iter().map(|part| text(part)).collect();
    payloads.push(finish("stop"));
    payloads.push(usage(11, 7));
    Canned::sse(&payloads)
}

pub(crate) fn provider(
    base_url: &str,
    api_key: &str,
    schema: CustomEndpointSchema,
    models: &[(&str, &str)],
) -> CustomModelProvider {
    CustomModelProvider {
        base_url: base_url.to_owned(),
        api_key: api_key.to_owned(),
        models: models
            .iter()
            .map(|(slug, config_key)| CustomModel {
                slug: (*slug).to_owned(),
                config_key: (*config_key).to_owned(),
                reasoning_effort: String::new(),
            })
            .collect(),
        schema: schema as i32,
    }
}

pub(crate) fn settings(providers: Vec<CustomModelProvider>, base: &str) -> api::request::Settings {
    api::request::Settings {
        model_config: Some(api::request::settings::ModelConfig {
            base: base.to_owned(),
            ..Default::default()
        }),
        custom_model_providers: Some(api::request::settings::CustomModelProviders { providers }),
        ..Default::default()
    }
}

/// A request selecting [`MODEL`] at [`BASE_URL`] with no key.
pub(crate) fn request(
    tasks: Vec<api::Task>,
    conversation_id: &str,
    input: api::request::Input,
) -> api::Request {
    request_to(
        provider(
            BASE_URL,
            "",
            CustomEndpointSchema::OpenaiChatCompletions,
            &[(MODEL, CONFIG_KEY)],
        ),
        tasks,
        conversation_id,
        input,
    )
}

pub(crate) fn request_to(
    provider: CustomModelProvider,
    tasks: Vec<api::Task>,
    conversation_id: &str,
    input: api::request::Input,
) -> api::Request {
    api::Request {
        task_context: Some(api::request::TaskContext { tasks }),
        input: Some(input),
        settings: Some(settings(vec![provider], CONFIG_KEY)),
        metadata: Some(api::request::Metadata {
            conversation_id: conversation_id.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(crate) fn query_input(query: &str, context: Option<api::InputContext>) -> api::request::Input {
    inputs(
        vec![
            api::request::input::user_inputs::user_input::Input::UserQuery(
                api::request::input::UserQuery {
                    query: query.to_owned(),
                    ..Default::default()
                },
            ),
        ],
        context,
    )
}

pub(crate) fn inputs(
    items: Vec<api::request::input::user_inputs::user_input::Input>,
    context: Option<api::InputContext>,
) -> api::request::Input {
    api::request::Input {
        context,
        r#type: Some(api::request::input::Type::UserInputs(
            api::request::input::UserInputs {
                inputs: items
                    .into_iter()
                    .map(|input| api::request::input::user_inputs::UserInput { input: Some(input) })
                    .collect(),
            },
        )),
    }
}

pub(crate) fn resume_input() -> api::request::Input {
    api::request::Input {
        context: None,
        r#type: Some(api::request::input::Type::ResumeConversation(
            api::request::input::ResumeConversation {},
        )),
    }
}

pub(crate) fn context(pwd: &str, seconds: i64) -> api::InputContext {
    api::InputContext {
        directory: Some(api::input_context::Directory {
            pwd: pwd.to_owned(),
            home: "/Users/tester".to_owned(),
            pwd_file_symbols_indexed: false,
        }),
        operating_system: Some(api::input_context::OperatingSystem {
            platform: "MacOS".to_owned(),
            distribution: String::new(),
        }),
        shell: Some(api::input_context::Shell {
            name: "zsh".to_owned(),
            version: "5.9".to_owned(),
        }),
        current_time: Some(prost_types::Timestamp { seconds, nanos: 0 }),
        ..Default::default()
    }
}

pub(crate) fn init(events: &[api::ResponseEvent]) -> &StreamInit {
    match events.first().and_then(|event| event.r#type.as_ref()) {
        Some(Type::Init(init)) => init,
        other => panic!("the stream starts with StreamInit, got {other:?}"),
    }
}

pub(crate) fn inits(events: &[api::ResponseEvent]) -> Vec<&StreamInit> {
    events
        .iter()
        .filter_map(|event| match &event.r#type {
            Some(Type::Init(init)) => Some(init),
            Some(Type::ClientActions(_) | Type::Finished(_)) | None => None,
        })
        .collect()
}

/// The stream's `StreamFinished`, after checking that it is the last event and that every
/// transaction opened before it is closed, without nesting: a transaction left open runs on into
/// the next request, whose rollback then breaks the conversation.
pub(crate) fn finished(events: &[api::ResponseEvent]) -> &StreamFinished {
    let finished: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.r#type {
            Some(Type::Finished(finished)) => Some(finished),
            _ => None,
        })
        .collect();
    assert_eq!(finished.len(), 1, "exactly one StreamFinished");
    let mut open = false;
    for kind in transaction_actions(events) {
        match kind {
            "begin" => assert!(!open, "a transaction opens while another is open"),
            "commit" | "rollback" => assert!(open, "a {kind} closes no open transaction"),
            other => unreachable!("{other}"),
        }
        open = kind == "begin";
    }
    assert!(!open, "the stream finishes with a transaction open");
    match events.last().and_then(|event| event.r#type.as_ref()) {
        Some(Type::Finished(finished)) => finished,
        other => panic!("the stream ends with StreamFinished, got {other:?}"),
    }
}

pub(crate) fn card(events: &[api::ResponseEvent]) -> &ChatGptSubscriptionError {
    match &finished(events).reason {
        Some(Reason::ChatgptSubscriptionError(card)) => card,
        other => panic!("the stream ends with an error card, got {other:?}"),
    }
}

pub(crate) fn is_done(events: &[api::ResponseEvent]) -> bool {
    matches!(finished(events).reason, Some(Reason::Done(_)))
}

pub(crate) fn actions(events: &[api::ResponseEvent]) -> Vec<&Action> {
    events
        .iter()
        .filter_map(|event| match &event.r#type {
            Some(Type::ClientActions(actions)) => Some(actions),
            _ => None,
        })
        .flat_map(|actions| &actions.actions)
        .filter_map(|action| action.action.as_ref())
        .collect()
}

/// The event and action kinds in order, for asserting the shape of a stream.
pub(crate) fn shape(events: &[api::ResponseEvent]) -> Vec<&'static str> {
    events
        .iter()
        .flat_map(|event| match &event.r#type {
            Some(Type::Init(_)) => vec!["init"],
            Some(Type::ClientActions(actions)) => actions
                .actions
                .iter()
                .map(|action| match &action.action {
                    Some(Action::CreateTask(_)) => "create_task",
                    Some(Action::AddMessagesToTask(add)) if add.messages.is_empty() => {
                        "add_nothing"
                    }
                    Some(Action::AddMessagesToTask(_)) => "add_messages",
                    Some(Action::AppendToMessageContent(_)) => "append",
                    Some(Action::UpdateTaskMessage(_)) => "update_message",
                    Some(Action::BeginTransaction(_)) => "begin",
                    Some(Action::CommitTransaction(_)) => "commit",
                    Some(Action::RollbackTransaction(_)) => "rollback",
                    _ => "other_action",
                })
                .collect(),
            Some(Type::Finished(_)) => vec!["finished"],
            None => vec!["empty"],
        })
        .collect()
}

pub(crate) fn transaction_actions(events: &[api::ResponseEvent]) -> Vec<&'static str> {
    shape(events)
        .into_iter()
        .filter(|kind| matches!(*kind, "begin" | "commit" | "rollback"))
        .collect()
}

pub(crate) fn root_creations(events: &[api::ResponseEvent]) -> usize {
    actions(events)
        .into_iter()
        .filter(|action| {
            matches!(action, Action::CreateTask(create) if create
                .task
                .as_ref()
                .is_some_and(|task| task.dependencies.is_none()))
        })
        .count()
}

/// The messages added by `AddMessagesToTask`, in order.
pub(crate) fn added_messages(events: &[api::ResponseEvent]) -> Vec<&api::Message> {
    actions(events)
        .into_iter()
        .filter_map(|action| match action {
            Action::AddMessagesToTask(add) => Some(&add.messages),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The client's task store, reduced to what decides whether a stream is accepted and what the next
/// request carries. Applies events with the client's own field mask code, so a mask path the client
/// would ignore shows up as missing text here too.
#[derive(Default)]
pub(crate) struct Store {
    pub(crate) token: Option<String>,
    pub(crate) tasks: Vec<api::Task>,
    /// Set by a test of a case in which the harness stops watching a command that may still run.
    pub(crate) may_stop_watching: bool,
}

/// The last of a subtask's `messages` in which the user or the subagent spoke or acted.
fn last_word(messages: &[api::Message]) -> Option<&api::Message> {
    messages
        .iter()
        .rev()
        .find(|message| match &message.message {
            Some(Kind::ToolCallResult(_)) => false,
            Some(Kind::ToolCall(_)) => ServerData::read(&message.server_message_data)
                .wait
                .is_none(),
            _ => true,
        })
}

/// A task as a transaction found it.
enum SavedTask {
    Existing(api::Task),
    /// A task the transaction created.
    New(String),
}

impl Store {
    pub(crate) fn apply(&mut self, events: &[api::ResponseEvent]) {
        let first = init(events);
        let inits = inits(events);
        assert!(
            inits.len() <= 2,
            "a stream carries at most two StreamInit events, got {}",
            inits.len()
        );
        assert!(
            inits.iter().all(|item| item.request_id == first.request_id),
            "every StreamInit in a stream carries the same request_id"
        );
        self.token = inits.last().map(|init| init.conversation_id.clone());
        finished(events);
        let mut transaction = None;
        for action in actions(events) {
            match action {
                Action::BeginTransaction(_) => transaction = Some(Vec::new()),
                Action::CommitTransaction(_) => transaction = None,
                Action::RollbackTransaction(_) => {
                    for saved in transaction.take().unwrap_or_default() {
                        match saved {
                            SavedTask::Existing(task) => {
                                let id = task.id.clone();
                                *self.task(&id) = task;
                            }
                            SavedTask::New(id) => self.tasks.retain(|task| task.id != id),
                        }
                    }
                }
                Action::CreateTask(create) => {
                    let task = create.task.clone().expect("CreateTask carries a task");
                    assert!(
                        task.dependencies.is_some() || self.tasks.is_empty(),
                        "a second root CreateTask deletes the root task"
                    );
                    assert!(
                        task.dependencies.is_none() || self.pointed_to().contains(&task.id),
                        "a subtask is created after the Subagent call that names it, or the \
                         client never makes it a subagent"
                    );
                    self.checkpoint(&mut transaction, &task.id);
                    self.tasks.push(task);
                }
                Action::AddMessagesToTask(add) => {
                    self.checkpoint(&mut transaction, &add.task_id);
                    self.task(&add.task_id)
                        .messages
                        .extend(add.messages.clone());
                }
                Action::AppendToMessageContent(append) => {
                    let patch = append.message.clone().unwrap();
                    let mask = append.mask.clone().unwrap();
                    let message = self.message(&append.task_id, &patch.id);
                    *message =
                        FieldMaskOperation::append(&api::MESSAGE_DESCRIPTOR, message, &patch, mask)
                            .apply()
                            .unwrap();
                }
                Action::UpdateTaskMessage(update) => {
                    let patch = update.message.clone().unwrap();
                    let mask = update.mask.clone().unwrap();
                    let message = self.message(&update.task_id, &patch.id);
                    *message =
                        FieldMaskOperation::update(&api::MESSAGE_DESCRIPTOR, message, &patch, mask)
                            .apply()
                            .unwrap();
                }
                other => panic!("unexpected action {other:?}"),
            }
        }
        if is_done(events) && !self.may_stop_watching {
            self.check_every_open_subtask_is_watched();
        }
    }

    /// The end of a command reaches the harness only as the result of a call the client still runs.
    /// So a stream that ends well leaves such a call out in every open subtask, except where it
    /// waits for the user: after the subagent answered in a command the model runs to interact
    /// with, and from the subagent's answer to a question to the next prompt, whatever comes back of
    /// the command in between.
    fn check_every_open_subtask_is_watched(&self) {
        for subtask_id in self.pointed_to() {
            let task = self
                .tasks
                .iter()
                .find(|task| task.id == subtask_id)
                .expect("the client has the subtask that an open Subagent call names");
            let is_answer =
                |message: &api::Message| matches!(message.message, Some(Kind::AgentOutput(_)));
            let answered_the_user = match self.mode(&subtask_id) {
                None | Some(CliMode::Wait) => false,
                Some(CliMode::Interact) => task.messages.last().is_some_and(is_answer),
                Some(CliMode::Query) => last_word(&task.messages).is_some_and(|message| {
                    is_answer(message) && ServerData::read(&message.server_message_data).answered
                }),
            };
            assert!(
                answered_the_user || !tool_results::unanswered(&task.messages).is_empty(),
                "no call is out in the open subtask {subtask_id}, so its command's end would never \
                 reach the harness"
            );
        }
    }

    /// What the subtask watches its command for.
    fn mode(&self, subtask_id: &str) -> Option<CliMode> {
        let opened = self.root().messages.iter().find(|message| {
            matches!(&message.message, Some(Kind::ToolCall(call))
                if matches!(&call.tool, Some(Tool::Subagent(subagent))
                    if subagent.task_id == subtask_id))
        })?;
        Some(ServerData::read(&opened.server_message_data).cli?.mode)
    }

    /// Saves the task `task_id` to the open transaction, as the client does the first time a
    /// transaction creates a task or adds messages to it. A rollback restores what was saved;
    /// appends and replacements save nothing.
    fn checkpoint(&self, transaction: &mut Option<Vec<SavedTask>>, task_id: &str) {
        let Some(saved) = transaction else {
            return;
        };
        let already_saved = saved.iter().any(|saved| match saved {
            SavedTask::Existing(task) => task.id == task_id,
            SavedTask::New(id) => id == task_id,
        });
        if !already_saved {
            saved.push(match self.tasks.iter().find(|task| task.id == task_id) {
                Some(task) => SavedTask::Existing(task.clone()),
                None => SavedTask::New(task_id.to_owned()),
            });
        }
    }

    fn task(&mut self, task_id: &str) -> &mut api::Task {
        self.tasks
            .iter_mut()
            .find(|task| task.id == task_id)
            .unwrap_or_else(|| panic!("task {task_id} exists (TaskNotFound otherwise)"))
    }

    fn message(&mut self, task_id: &str, message_id: &str) -> &mut api::Message {
        self.task(task_id)
            .messages
            .iter_mut()
            .find(|message| message.id == message_id)
            .unwrap_or_else(|| panic!("message {message_id} exists"))
    }

    pub(crate) fn root(&self) -> &api::Task {
        &self.tasks[0]
    }

    /// The subtask created last.
    pub(crate) fn subtask(&self) -> &api::Task {
        self.tasks
            .iter()
            .skip(1)
            .last()
            .expect("a subtask was created")
    }

    /// The request the client sends with `input`: the root, and each subtask while a Subagent call
    /// in the root that no result answers names it.
    pub(crate) fn request(&self, input: api::request::Input) -> api::Request {
        let open = self.pointed_to();
        let tasks = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(index, task)| *index == 0 || open.contains(&task.id))
            .map(|(_, task)| task.clone())
            .collect();
        request(tasks, self.token.as_deref().unwrap_or_default(), input)
    }

    /// The tasks that a Subagent call in the root names while no result answers it.
    fn pointed_to(&self) -> Vec<String> {
        let Some(root) = self.tasks.first() else {
            return Vec::new();
        };
        let answered: Vec<_> = root
            .messages
            .iter()
            .filter_map(|message| {
                let Some(Kind::ToolCallResult(result)) = &message.message else {
                    return None;
                };
                Some(result.tool_call_id.as_str())
            })
            .collect();
        root.messages
            .iter()
            .filter_map(|message| {
                let Some(Kind::ToolCall(call)) = &message.message else {
                    return None;
                };
                let Some(Tool::Subagent(subagent)) = &call.tool else {
                    return None;
                };
                (!answered.contains(&call.tool_call_id.as_str())).then(|| subagent.task_id.clone())
            })
            .collect()
    }

    /// The store as a restart restores it: every task through its persisted encoding.
    pub(crate) fn restored(&self) -> Self {
        Self {
            token: self.token.clone(),
            tasks: self
                .tasks
                .iter()
                .map(|task| api::Task::decode(task.encode_to_vec().as_slice()).unwrap())
                .collect(),
            may_stop_watching: self.may_stop_watching,
        }
    }
}
