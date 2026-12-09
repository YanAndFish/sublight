//! In-process agent loop: turns a protocol request into the response event stream by calling a
//! user-configured model endpoint directly.
//!
//! The harness keeps no state between requests. Every call rebuilds the model input from the task
//! history the request carries, and every stream starts with `StreamInit` and ends with
//! `StreamFinished`, failures included.

mod cards;
mod chat_completions;
pub mod endpoint;
mod env;
mod events;
mod prompt;
mod reason;
mod secret;
mod server_data;
mod shell_guard;
mod tool_results;
mod tools;
mod transcript;
mod transport;
mod turn;
mod wait;

use std::collections::HashSet;
use std::iter;
use std::pin::pin;
use std::time::Duration;

use api::client_action::Action;
use api::message::Message as MessageKind;
use async_stream::stream;
use cards::{Card, CardContext};
use chat_completions::client::{self, Delta, Finished, Step};
use chat_completions::error::Failure;
use chat_completions::wire::{Reasoning, Usage};
use endpoint::{ResolveError, ResolvedEndpoint};
pub use env::{Clock, CommandSplitter, HarnessEnv, IdSource};
use events::{Finish, OutputWriter, Stamp};
use futures::{Stream, StreamExt as _};
use prompt::PromptValues;
pub use secret::Secret;
use server_data::{ModelCall, ServerData};
use shell_guard::ShellKind;
use tools::Cause;
pub use transport::{HeaderValue, HttpRequest, HttpResponse, Transport, TransportError};
use turn::{NewInput, Root, Turn, TurnInput};
use wait::Hop;
use warp_multi_agent_api as api;

const HARNESS_CONVERSATION_PREFIX: &str = "native-harness:";

/// How many more times one request calls the model after a round whose tool calls could not run,
/// whatever the reason.
const MAX_REJECTED_ROUNDS: u32 = 2;

/// How often a transient failure is retried before any output of the model call has streamed.
const MAX_RETRIES: u32 = 3;
/// How long after a model call's first attempt began a retry may still start. Retries are for
/// failures that come back quickly; a slow one is reported rather than waited out again.
const RETRY_WINDOW: Duration = Duration::from_secs(60);
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(10);
/// The longest delay a server's retry-after header can impose.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Whether `token` was minted by the harness.
pub fn is_harness_conversation(token: &str) -> bool {
    token
        .strip_prefix(HARNESS_CONVERSATION_PREFIX)
        .is_some_and(|id| !id.is_empty())
}

/// Answers `request` with the model at `endpoint`, offering the tools the request declares.
///
/// When the model calls tools, the calls go out as the stream's last messages, before
/// `StreamFinished`, and only when every call of the round can run. A round whose calls cannot
/// run, malformed calls and commands that would end or break the user's shell session among
/// them, is withdrawn from the task, and the model is told what was wrong and called again, a
/// bounded number of times; after the last such round, a card says why nothing ran.
///
/// A request whose results say a command the model ran is still running is answered with a read
/// of that command and no model call, while the time the model expected it to take lasts.
///
/// When the endpoint refuses a model input that holds images before any output, as one that takes
/// no images does, and no earlier model call of the request was answered, the model is called once
/// more with a note in place of each image, and the request's later model calls keep that input.
///
/// Pins an unpinned conversation with a second `StreamInit` once the endpoint produces output, or
/// when a model call that no call without images replaces finishes after a response from the
/// endpoint. Transient responses later replaced by an unreachable retry, a refusal of images
/// followed by a call without images that cannot reach the endpoint, and anything cancelled before
/// any output leave the conversation unpinned.
///
/// Returns immediately and does no I/O until polled. Dropping the stream drops the HTTP body.
/// Always ends with `StreamFinished`; failures are reported in-band, never as a missing terminator.
pub fn run(
    request: api::Request,
    endpoint: ResolvedEndpoint,
    env: HarnessEnv,
) -> impl Stream<Item = api::ResponseEvent> + Send + 'static {
    stream! {
        let turn = Turn::from_request(request);
        let pinned = turn
            .conversation_token
            .as_deref()
            .is_some_and(is_harness_conversation);
        let offered = tools::offered(&turn.supported_tools);
        let can_read_output = turn
            .supported_tools
            .contains(&(api::ToolType::ReadShellCommandOutput as i32));
        let (opening, opened) = open(turn, &env);
        for event in opening {
            yield event;
        }
        let Opened {
            stamp,
            history,
            hop,
            shell,
        } = match opened {
            Ok(opened) => opened,
            Err(refusal) => {
                yield events::finished(Finish::Card(refusal.card()), Vec::new());
                return;
            }
        };
        if let Some(hop) = hop.filter(|_| can_read_output) {
            log::debug!(
                "Waiting up to {} s for command {} without a model call",
                hop.wait.hop_seconds,
                hop.command_id
            );
            yield events::action(events::wait_read(hop, &stamp));
            yield events::finished(Finish::Done, Vec::new());
            return;
        }
        let card_context = CardContext {
            host: endpoint.host(),
            model: endpoint.model().to_owned(),
            has_key: endpoint.api_key().is_some(),
            settings_url: env.settings_url.clone(),
        };
        let system_prompt = prompt::system_prompt(&PromptValues {
            product_name: &env.product_name,
            model_name: endpoint.model(),
        });
        let definitions = tools::definitions(&offered);
        let mut messages = transcript::chat_messages(system_prompt, &history);
        let mut pending_pin = (!pinned).then(|| stamp.request_id.clone());
        let mut writer = OutputWriter::new(stamp.clone());
        let mut usage: Option<Usage> = None;
        let mut rejected_rounds = 0;
        // Once a model call of this request was answered, the endpoint took the images; a later
        // failure is about something else.
        let mut input_accepted = false;
        let mut taken_ids: HashSet<String> = history
            .iter()
            .filter_map(|message| ServerData::read(&message.server_message_data).model_call)
            .map(|call| call.id)
            .collect();
        let ending = loop {
            let http_request =
                client::chat_request(&endpoint, &messages, &definitions, &env.user_agent);
            let mut call = pin!(model_call(
                &env,
                http_request,
                endpoint.api_key().cloned(),
                card_context.host.clone(),
            ));
            let mut round = RoundOutput::default();
            let mut streamed = false;
            let mut end = None;
            while let Some(event) = call.next().await {
                match event {
                    CallEvent::Delta(delta) => {
                        streamed = true;
                        if let Some(request_id) = pending_pin.take() {
                            let token =
                                format!("{HARNESS_CONVERSATION_PREFIX}{}", env.ids.new_id());
                            yield events::stream_init(token, request_id);
                        }
                        round.record(&delta);
                        for action in writer.write(delta) {
                            yield events::action(action);
                        }
                    }
                    CallEvent::End { outcome, responded } => end = Some((outcome, responded)),
                }
            }
            let (outcome, responded) = end.unwrap_or((Err(Failure::Incomplete), false));
            if let Err(failure) = &outcome
                && !streamed
                && !input_accepted
                && failure.may_refuse_input()
                && let Some(without_images) = transcript::without_images(&messages)
            {
                log::warn!(
                    "The model endpoint refused an input that holds images ({failure:?}); calling \
                     it again without them"
                );
                messages = without_images;
                continue;
            }
            if responded && let Some(request_id) = pending_pin.take() {
                let token = format!("{HARNESS_CONVERSATION_PREFIX}{}", env.ids.new_id());
                yield events::stream_init(token, request_id);
            }
            let finished = match outcome {
                Ok(finished) => finished,
                Err(failure) => break Ending::Failed(failure),
            };
            input_accepted = true;
            if let Some(used) = finished.usage {
                log::debug!(
                    "A model call to {} used {} prompt and {} completion tokens",
                    endpoint.model(),
                    used.input,
                    used.output
                );
            }
            usage = match (usage, finished.usage) {
                (Some(total), Some(more)) => Some(total + more),
                (total, more) => total.or(more),
            };
            if finished.calls.is_empty() {
                break Ending::Done(Vec::new());
            }
            if offered.is_empty() {
                log::debug!(
                    "Ignored {} tool call(s) the model streamed without being offered tools",
                    finished.calls.len()
                );
                if round.text.trim().is_empty() {
                    break Ending::ToolNotOffered;
                }
                break Ending::Done(Vec::new());
            }
            let calls = tools::model_calls(finished.calls, &mut taken_ids, &*env.ids);
            match tools::check(&offered, &calls, finished.finish_reason, shell, &*env.splitter) {
                Ok(actions) => break Ending::Done(calls.into_iter().zip(actions).collect()),
                Err(rejected) => {
                    if rejected_rounds == MAX_REJECTED_ROUNDS {
                        break Ending::Rejected(rejected.cause);
                    }
                    rejected_rounds += 1;
                    log::debug!(
                        "Calling the model again: a round of {} tool call(s) was rejected ({})",
                        calls.len(),
                        rejected.cause.kind()
                    );
                    for action in writer.withdraw() {
                        yield events::action(action);
                    }
                    messages.extend(transcript::rejected_round(
                        round.text,
                        round.reasoning,
                        &calls,
                        rejected.texts,
                    ));
                }
            }
        };
        // A rejected round, or one of only calls while no tool was offered, ran nothing. Kept, its
        // text would read as the answer above the card, and the card's Retry would ask the model
        // to continue it. What a failed round streamed stays for its card's Retry to continue.
        let closing = match ending {
            Ending::Done(_) | Ending::Failed(_) => writer.commit(),
            Ending::Rejected(_) | Ending::ToolNotOffered => writer.withdraw(),
        };
        for action in closing {
            yield events::action(action);
        }
        let usage = usage
            .map(|usage| events::token_usage(endpoint.model(), usage))
            .into_iter()
            .collect();
        match ending {
            Ending::Done(calls) => {
                if !calls.is_empty() {
                    yield events::action(events::tool_calls(calls, &stamp));
                }
                yield events::finished(Finish::Done, usage);
            }
            Ending::Failed(failure) => {
                log::warn!("Model call to {} failed: {failure:?}", card_context.host);
                let card = cards::for_failure(failure, &card_context);
                yield events::finished(Finish::Card(card), usage);
            }
            Ending::Rejected(cause) => {
                log::warn!("The model kept sending rounds that were rejected ({})", cause.kind());
                let card = cards::rejected_rounds(&cause, &card_context);
                yield events::finished(Finish::Card(card), usage);
            }
            Ending::ToolNotOffered => {
                let card = cards::tool_not_offered(&card_context);
                yield events::finished(Finish::Card(card), usage);
            }
        }
    }
}

/// How a request's model calls ended.
enum Ending {
    /// With the calls to run, which may be none.
    Done(Vec<(ModelCall, api::message::tool_call::Tool)>),
    Failed(Failure),
    /// The model sent calls that could not run once too often, the last time for this reason.
    Rejected(Cause),
    /// The model answered only with calls while no tool was offered.
    ToolNotOffered,
}

/// What one model call streamed, for the model input of a round that is called again.
#[derive(Default)]
struct RoundOutput {
    text: String,
    reasoning: Option<Reasoning>,
}

impl RoundOutput {
    fn record(&mut self, delta: &Delta) {
        match delta {
            Delta::Text(text) => self.text.push_str(text),
            Delta::Reasoning(field, text) => match &mut self.reasoning {
                Some(reasoning) => reasoning.text.push_str(text),
                None => {
                    self.reasoning = Some(Reasoning {
                        field: *field,
                        text: text.clone(),
                    });
                }
            },
        }
    }
}

enum CallEvent {
    Delta(Delta),
    /// The model call's last event.
    End {
        outcome: Result<Finished, Failure>,
        /// Whether the endpoint answered the call's last attempt.
        responded: bool,
    },
}

/// One model call: its first attempt, and up to [`MAX_RETRIES`] retries of a transient failure
/// that came before any output of this call.
fn model_call(
    env: &HarnessEnv,
    request: HttpRequest,
    key: Option<Secret>,
    host: String,
) -> impl Stream<Item = CallEvent> + Send + 'static {
    let transport = env.transport.clone();
    let clock = env.clock.clone();
    stream! {
        let started = clock.instant();
        let mut retries = 0;
        let mut wrote_output = false;
        loop {
            let mut steps = pin!(client::attempt(
                transport.clone(),
                clock.clone(),
                request.clone(),
                key.clone(),
            ));
            let mut responded = false;
            let mut outcome = Err(Failure::Incomplete);
            while let Some(step) = steps.next().await {
                match step {
                    Step::Responded => responded = true,
                    Step::Delta(delta) => {
                        wrote_output = true;
                        yield CallEvent::Delta(delta);
                    }
                    Step::Finished(finished) => outcome = Ok(finished),
                    Step::Failed(failure) => outcome = Err(failure),
                }
            }
            let elapsed = clock.instant().duration_since(started);
            match outcome {
                Err(failure)
                    if failure.is_transient() && !wrote_output && retries < MAX_RETRIES =>
                {
                    let delay = backoff(retries, failure.retry_after());
                    if elapsed + delay > RETRY_WINDOW {
                        yield CallEvent::End { outcome: Err(failure), responded };
                        return;
                    }
                    log::debug!(
                        "Model call to {host} failed with {failure:?}; retrying in {delay:?}"
                    );
                    clock.sleep(delay).await;
                    retries += 1;
                }
                outcome => {
                    yield CallEvent::End { outcome, responded };
                    return;
                }
            }
        }
    }
}

/// The stream for a request that cannot start. It keeps the conversation's token, or mints one
/// without the harness mark, so the conversation stays unpinned. A request that no endpoint could
/// answer ends with the card that says so rather than the one for `error`.
pub fn refuse(
    request: api::Request,
    error: ResolveError,
    env: HarnessEnv,
) -> impl Stream<Item = api::ResponseEvent> + Send + 'static {
    stream! {
        log::debug!("Refusing a request: {error}");
        let (opening, opened) = open(Turn::from_request(request), &env);
        for event in opening {
            yield event;
        }
        let card = match opened {
            Ok(_) => cards::for_resolve_error(&error, env.settings_url.as_ref()),
            Err(refusal) => refusal.card(),
        };
        yield events::finished(Finish::Card(card), Vec::new());
    }
}

enum Refusal {
    MissingRootTask,
    UnsupportedInput(&'static str),
    /// A resume on a root task that holds no user query, which would call the model on the system
    /// prompt alone.
    NothingToResume,
}

impl Refusal {
    fn card(&self) -> Card {
        match self {
            Self::MissingRootTask => cards::missing_root_task(),
            Self::UnsupportedInput(kind) => cards::unsupported_input(kind),
            Self::NothingToResume => cards::nothing_to_resume(),
        }
    }
}

struct Opened {
    stamp: Stamp,
    /// The root task's messages, the written-back inputs included.
    history: Vec<api::Message>,
    /// The read to send in place of a model call, while a command is waited for.
    hop: Option<Hop>,
    shell: ShellKind,
}

/// Builds the opening events for `turn` and either the context for the model call or a refusal.
fn open(turn: Turn, env: &HarnessEnv) -> (Vec<api::ResponseEvent>, Result<Opened, Refusal>) {
    let Turn {
        conversation_token,
        root,
        input,
        supported_tools: _,
    } = turn;
    let request_id = env.ids.new_id();
    let (actions, opened) = prepare(root, input, &request_id, env);
    let conversation_id = conversation_token.unwrap_or_else(|| env.ids.new_id());
    let opening = iter::once(events::stream_init(conversation_id, request_id))
        .chain(actions.into_iter().map(events::action))
        .collect();
    (opening, opened)
}

/// The actions that set up the root task for the model call, or for the read that replaces it. A
/// cancel result goes in first for every call that neither the history nor the new results answer,
/// so each call has exactly one; the new results follow, and the queries go in last. The client
/// restores an exchange whose last input is a cancel result as cancelled.
fn prepare(
    root: Root,
    input: TurnInput,
    request_id: &str,
    env: &HarnessEnv,
) -> (Vec<Action>, Result<Opened, Refusal>) {
    let mut actions = Vec::new();
    let (task_id, mut history) = match root {
        Root::New => {
            let task_id = env.ids.new_id();
            actions.push(events::create_root_task(&task_id));
            (task_id, Vec::new())
        }
        Root::Existing { id, history } => (id, history),
        Root::Missing => return (actions, Err(Refusal::MissingRootTask)),
    };
    let stamp = Stamp {
        task_id,
        request_id: request_id.to_owned(),
        ids: env.ids.clone(),
        clock: env.clock.clone(),
    };
    let mut hop = None;
    let context = match input {
        TurnInput::New { items, context } => {
            let (results, queries): (Vec<_>, Vec<_>) = items
                .into_iter()
                .partition(|item| matches!(item, NewInput::ToolCallResult { .. }));
            let answered: HashSet<&str> = results
                .iter()
                .filter_map(|item| match item {
                    NewInput::ToolCallResult { tool_call_id, .. } => Some(tool_call_id.as_str()),
                    NewInput::UserQuery(_) => None,
                })
                .collect();
            let unanswered = tool_results::unanswered(&history)
                .into_iter()
                .filter(|id| !answered.contains(id.as_str()))
                .collect();
            let start = history.len();
            history.extend(events::cancelled(unanswered, &stamp));
            history.extend(events::written_back(results, context.as_deref(), &stamp));
            history.extend(events::written_back(queries, context.as_deref(), &stamp));
            let written = history[start..].to_vec();
            log_ignored_context(&written);
            hop = wait::next_hop(&history[..start], &written, env.clock.now());
            actions.push(events::add_messages(&stamp.task_id, written));
            context
        }
        TurnInput::Resume { context } => {
            let has_query = history
                .iter()
                .any(|message| matches!(message.message, Some(MessageKind::UserQuery(_))));
            if !has_query {
                log::debug!("Refusing to resume a conversation that holds no query");
                return (actions, Err(Refusal::NothingToResume));
            }
            let cancels = events::cancelled(tool_results::unanswered(&history), &stamp);
            if !cancels.is_empty() {
                actions.push(events::add_messages(&stamp.task_id, cancels.clone()));
                history.extend(cancels);
            }
            context
        }
        TurnInput::Unsupported(kind) => {
            log::debug!("Refusing unsupported input: {kind}");
            return (actions, Err(Refusal::UnsupportedInput(kind)));
        }
    };
    let shell = session_shell(context.as_deref(), &history);
    (
        actions,
        Ok(Opened {
            stamp,
            history,
            hop,
            shell,
        }),
    )
}

/// The shell the session runs: the one the request's `context` names, or else the one named by the
/// latest input context in `history` that names a shell.
fn session_shell(context: Option<&api::InputContext>, history: &[api::Message]) -> ShellKind {
    let earlier = history.iter().rev().filter_map(|message| {
        if let Some(MessageKind::UserQuery(query)) = &message.message {
            query.context.as_ref()
        } else if let Some(MessageKind::ToolCallResult(result)) = &message.message {
            result.context.as_ref()
        } else {
            None
        }
    });
    context
        .into_iter()
        .chain(earlier)
        .filter_map(|context| context.shell.as_ref())
        .map(|shell| shell.name.trim())
        .find(|name| !name.is_empty())
        .map_or(ShellKind::Unknown, ShellKind::from_name)
}

fn log_ignored_context(written: &[api::Message]) {
    for message in written {
        if let Some(api::message::Message::UserQuery(query)) = &message.message {
            let ignored = prompt::ignored_context(query);
            if !ignored.is_empty() {
                log::debug!("The model input leaves out: {}", ignored.join(", "));
            }
        }
    }
}

/// The delay before retry number `retries + 1`: exponential from [`FIRST_BACKOFF`] up to
/// [`MAX_BACKOFF`], never shorter than what the server asked for (up to [`MAX_RETRY_AFTER`]).
fn backoff(retries: u32, retry_after: Option<Duration>) -> Duration {
    let exponential = FIRST_BACKOFF
        .saturating_mul(2u32.saturating_pow(retries))
        .min(MAX_BACKOFF);
    exponential.max(retry_after.unwrap_or_default().min(MAX_RETRY_AFTER))
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
