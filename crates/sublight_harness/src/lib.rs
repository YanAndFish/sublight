//! In-process agent loop: turns a protocol request into the response event stream by calling a
//! user-configured model endpoint directly.
//!
//! The harness keeps no state between requests. Every call rebuilds the model input from the task
//! history the request carries, and every stream starts with `StreamInit` and ends with
//! `StreamFinished`, failures included.

mod cards;
mod chat_completions;
mod command_session;
mod compaction;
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
mod usage;
mod wait;

use std::collections::HashSet;
use std::iter;
use std::pin::pin;
use std::time::Duration;

use api::client_action::Action;
use api::message::Message as MessageKind;
use api::response_event::stream_finished::ConversationUsageMetadata;
use async_stream::stream;
use cards::{Card, CardContext};
use chat_completions::client::{self, Delta, Finished, Step as CallStep};
use chat_completions::error::Failure;
use chat_completions::wire::{ChatMessage, Reasoning, Usage};
use command_session::{CommandSession, Decision, Opening};
use compaction::{Compaction, SincePoint, SummaryWriter};
use endpoint::{Endpoints, ResolveError, ResolvedEndpoint};
pub use env::{Clock, CommandSplitter, HarnessEnv, IdSource};
use events::{Finish, OutputWriter, Stamp};
use futures::{Stream, StreamExt as _};
use prompt::PromptValues;
pub use secret::Secret;
use server_data::{CliMode, InputUsage, ModelCall, ServerData};
use shell_guard::ShellKind;
use tools::Cause;
pub use transport::{HeaderValue, HttpRequest, HttpResponse, Transport, TransportError};
use turn::{NewInput, Root, Turn, TurnInput};
pub use usage::conversation_usage;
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

/// Answers `request` with the models `endpoints` names, offering the tools the request declares.
///
/// When the model calls tools, the calls go out as the stream's last messages, before
/// `StreamFinished`, and only when every call of the round can run. A round whose calls cannot
/// run, malformed calls and commands that would end or break the user's shell session among
/// them, is withdrawn from the task, and the model is told what was wrong and called again, a
/// bounded number of times; after the last such round, a card says why nothing ran.
///
/// A command the model ran that comes back still running goes on under a CLI subtask, which the
/// client shows as monitored by an agent: the harness reads it there without a model call while the
/// time the model expected it to take lasts. Past that time, or once the user speaks in the
/// subtask, a subagent with a model conversation of its own looks after the command, one call per
/// round, until the command ends; then the subtask closes and the main model hears how the command
/// came out, in the same request. Once the subagent answers without a call, the harness reads the
/// command on, without a model call, until it ends. A command the model ran interactively goes to
/// the subagent in the request that opens its subtask, and an answer without a call leaves it to
/// the user. So does a question the user asks about a command of their own, which opens a subtask
/// for that command. The main model is not called while the subtask is open.
///
/// The main model's history is compacted into a summary (see [`compaction`]) on `/compact`, which
/// then ends the stream; before a model call whose input is projected to reach the threshold
/// (`min(HarnessEnv::auto_compact_tokens, 90% of the context window)`); and once, followed by the
/// call again, when the endpoint refuses a call as too long for its context before any output. The
/// prompts the model has not answered yet, whichever request brought them, stay out of the summary
/// and follow it as they are, and with nothing answered since the last summary there is nothing to
/// compact. Only a refused call with several such prompts and nothing answered summarizes those
/// before the latest request's. A compaction call the endpoint refuses as too long before any
/// output is made once more on what the input of the main model's last answered call held, when that
/// holds more than the compaction point; the messages its round stored and everything after them
/// follow the summary as they are. Each main model call that a round keeps records the size of its
/// input on the round's last message, and every stream finishes with the share of the window the
/// latest record takes.
///
/// When the endpoint refuses a model input that holds images before any output, as one that takes
/// no images does, and no earlier model call of the same agent in the request was answered, the
/// model is called once more with a note in place of each image, and that agent's later model calls
/// in the request, those before and after a compaction among them, leave the images out as well.
///
/// Pins an unpinned conversation with a second `StreamInit` once the endpoint produces output, or
/// when a model call finishes after a response from the endpoint and no call without images
/// follows it. Transient responses later replaced by an unreachable retry, a refusal followed by a
/// call without images that cannot reach the endpoint, and anything cancelled before any output
/// leave the conversation unpinned.
///
/// Returns immediately and does no I/O until polled. Dropping the stream drops the HTTP body.
/// Always ends with `StreamFinished`; failures are reported in-band, never as a missing terminator.
pub fn run(
    request: api::Request,
    endpoints: Endpoints,
    env: HarnessEnv,
) -> impl Stream<Item = api::ResponseEvent> + Send + 'static {
    stream! {
        let turn = Turn::from_request(request);
        let pinned = turn
            .conversation_token
            .as_deref()
            .is_some_and(is_harness_conversation);
        let offered = tools::offered(&turn.supported_tools);
        let cli_offered = tools::cli::offered(&turn.cli_agent_tools);
        let supported_tools = turn.supported_tools.clone();
        let window = endpoints.main.context_window();
        let reported_before = reported(&turn.root, window);
        let only_summarizes = turn.wants_only_a_summary();
        let (opening, opened) = open(turn, &env, Reply::Answer);
        for event in opening {
            yield event;
        }
        let Opened {
            stamp,
            mut history,
            next,
            shell,
        } = match opened {
            Ok(opened) => opened,
            Err(refusal) => {
                yield events::finished(Finish::Card(refusal.card()), Vec::new(), reported_before);
                return;
            }
        };
        let (agent, mut pending) = match next {
            Next::CallModel => (Agent::Main, None),
            Next::Compact(instructions) => (Agent::Main, Some(Compaction::Requested(instructions))),
            Next::CallSubagent(session) => (Agent::Subagent(session), None),
            Next::Finish => {
                yield events::finished(Finish::Done, Vec::new(), report(&history, None, window));
                return;
            }
        };
        let mut pending_pin = (!pinned).then(|| stamp.request_id.clone());
        let mut taken_ids: HashSet<String> = agent
            .subtask_history()
            .iter()
            .chain(&history)
            .filter_map(|message| ServerData::read(&message.server_message_data).model_call)
            .map(|call| call.id)
            .collect();
        let endpoint = match &agent {
            Agent::Main => &endpoints.main,
            Agent::Subagent(_) => &endpoints.cli_agent,
        };
        let task_stamp = match &agent {
            Agent::Main => stamp.clone(),
            Agent::Subagent(session) => stamp.for_task(session.subtask_id.clone()),
        };
        let card_context = CardContext {
            host: endpoint.host(),
            model: endpoint.model().to_owned(),
            has_key: endpoint.api_key().is_some(),
            settings_url: env.settings_url.clone(),
        };
        let values = PromptValues {
            product_name: &env.product_name,
            model_name: endpoint.model(),
        };
        let system_prompt = match &agent {
            Agent::Main => prompt::system_prompt(&values),
            Agent::Subagent(_) => prompt::cli_subagent_prompt(&values),
        };
        let (definitions, nothing_offered, mut messages) = match &agent {
            Agent::Main => (
                tools::definitions(&offered),
                offered.is_empty(),
                transcript::chat_messages(system_prompt.clone(), &history),
            ),
            Agent::Subagent(session) => (
                tools::cli::definitions(&cli_offered),
                cli_offered.is_empty(),
                transcript::subagent_messages(system_prompt.clone(), &history, session),
            ),
        };
        if let Agent::Main = agent
            && pending.is_none()
            && !SincePoint::of(&history).answered().is_empty()
            && usage::projected(&history, usage::estimate(&messages, &definitions))
                >= usage::threshold(window, env.auto_compact_tokens)
        {
            log::debug!("Compacting the conversation before calling the model");
            pending = Some(Compaction::Auto);
        }
        let mut writer = OutputWriter::new(task_stamp.clone());
        let mut usage: Option<Usage> = None;
        let mut rejected_rounds = 0;
        // Once a model call of this agent was answered, the endpoint took the images; a later
        // failure is about something else.
        let mut input_accepted = false;
        // Whether the endpoint refused the images, which this agent's calls then leave out.
        let mut images_refused = false;
        let mut compacted = false;
        // The size of the input of the main model's last answered call.
        let mut record = None;
        let ending = loop {
            if let Some(compaction) = pending.take() {
                compacted = true;
                let instructions = match &compaction {
                    Compaction::Requested(instructions) => instructions.as_str(),
                    Compaction::Auto => "",
                };
                let asked = prompt::compaction_prompt(instructions);
                let since = SincePoint::of(&history);
                let mut covered = since.coverable();
                let mut narrower = Some(since.narrower()).filter(|range| !range.is_empty());
                let mut input = as_accepted(
                    transcript::compaction_messages(
                        system_prompt.clone(),
                        &since,
                        covered,
                        asked.clone(),
                    ),
                    images_refused,
                );
                let (mut summary, opening) = SummaryWriter::open(task_stamp.clone());
                for action in opening {
                    yield events::action(action);
                }
                let outcome = loop {
                    let http_request =
                        client::chat_request(endpoint, &input, &definitions, &env.user_agent);
                    let mut call = pin!(model_call(
                        &env,
                        http_request,
                        endpoint.api_key().cloned(),
                        card_context.host.clone(),
                    ));
                    let mut streamed = false;
                    let mut end = None;
                    while let Some(event) = call.next().await {
                        match event {
                            CallEvent::Delta(delta) => {
                                streamed = true;
                                if let Some(init) = take_pin(&mut pending_pin, &*env.ids) {
                                    yield init;
                                }
                                // The text is the summary; reasoning and tool calls are dropped.
                                if let Delta::Text(text) = delta {
                                    yield events::action(summary.append(text));
                                }
                            }
                            CallEvent::End { outcome, responded } => {
                                end = Some((outcome, responded));
                            }
                        }
                    }
                    let (outcome, responded) = end.unwrap_or((Err(Failure::Incomplete), false));
                    if let Err(failure) = &outcome
                        && !streamed
                        && failure.may_refuse_input()
                        && let Some(without_images) = transcript::without_images(&input)
                    {
                        log::warn!(
                            "The model endpoint refused a compaction input that holds images \
                             ({failure:?}); calling it again without them"
                        );
                        input = without_images;
                        images_refused |= !input_accepted;
                        continue;
                    }
                    if let Err(Failure::ContextOverflow { .. }) = &outcome
                        && !streamed
                        && let Some(answered) = narrower.take()
                    {
                        log::info!(
                            "The model endpoint refused the compaction input as too long for its \
                             context; compacting what its last answered call held"
                        );
                        covered = answered;
                        input = as_accepted(
                            transcript::compaction_messages(
                                system_prompt.clone(),
                                &since,
                                covered,
                                asked.clone(),
                            ),
                            images_refused,
                        );
                        continue;
                    }
                    if responded && let Some(init) = take_pin(&mut pending_pin, &*env.ids) {
                        yield init;
                    }
                    break outcome;
                };
                let finished = match outcome {
                    Ok(finished) => finished,
                    Err(failure) => {
                        for action in summary.withdraw() {
                            yield events::action(action);
                        }
                        break Ending::Failed(failure);
                    }
                };
                log_usage(endpoint, finished.usage);
                usage = add_usage(usage, finished.usage);
                if summary.text().trim().is_empty() {
                    for action in summary.withdraw() {
                        yield events::action(action);
                    }
                    break Ending::NoSummary;
                }
                let token_count = finished
                    .usage
                    .map(|used| used.output)
                    .filter(|&tokens| tokens > 0)
                    .unwrap_or_else(|| usage::text_tokens(summary.text()));
                let mut data = ServerData {
                    covers_through: covered.last().map(|message| message.id.clone()),
                    ..Default::default()
                };
                let mut finished_summary =
                    summary.finished(i32::try_from(token_count).unwrap_or(i32::MAX));
                finished_summary.server_message_data = data.encode();
                history.push(finished_summary);
                messages = as_accepted(
                    transcript::chat_messages(system_prompt.clone(), &history),
                    images_refused,
                );
                let estimate = usage::estimate(&messages, &definitions);
                data.usage = Some(InputUsage {
                    tokens: estimate,
                    estimated: true,
                    estimate,
                });
                let stored = history.last_mut().expect("the summary was just added");
                stored.server_message_data = data.encode();
                for action in summary.finish(stored) {
                    yield events::action(action);
                }
                match compaction {
                    Compaction::Requested(_) => break Ending::Compacted,
                    Compaction::Auto => continue,
                }
            }
            let estimate = usage::estimate(&messages, &definitions);
            let http_request =
                client::chat_request(endpoint, &messages, &definitions, &env.user_agent);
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
                        if let Some(init) = take_pin(&mut pending_pin, &*env.ids) {
                            yield init;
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
                    "The model endpoint refused an input that holds images ({failure:?}); \
                     calling it again without them"
                );
                messages = without_images;
                images_refused = true;
                continue;
            }
            if let (Agent::Main, Err(Failure::ContextOverflow { .. })) = (&agent, &outcome)
                && !streamed
                && !compacted
                && !SincePoint::of(&history).coverable().is_empty()
            {
                log::info!(
                    "The model endpoint refused the input as too long for its context; \
                     compacting the conversation and calling it again"
                );
                pending = Some(Compaction::Auto);
                continue;
            }
            if responded && let Some(init) = take_pin(&mut pending_pin, &*env.ids) {
                yield init;
            }
            let finished = match outcome {
                Ok(finished) => finished,
                Err(failure) => break Ending::Failed(failure),
            };
            input_accepted = true;
            log_usage(endpoint, finished.usage);
            usage = add_usage(usage, finished.usage);
            if let Agent::Main = agent {
                record = Some(usage::record(finished.usage, estimate));
            }
            if finished.calls.is_empty() {
                break Ending::Done(Vec::new());
            }
            if nothing_offered {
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
            let checked = match &agent {
                Agent::Main => {
                    tools::check(&offered, &calls, finished.finish_reason, shell, &*env.splitter)
                        .map(|actions| Ending::Done(calls.iter().cloned().zip(actions).collect()))
                }
                Agent::Subagent(session) => tools::cli::check(
                    &cli_offered,
                    &calls,
                    finished.finish_reason,
                    &session.command_id,
                )
                .map(|action| Ending::Done(calls.iter().cloned().zip([action]).collect())),
            };
            match checked {
                Ok(ending) => break ending,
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
        // A kept round records the size of its model input on its last message, or on its first
        // call when it wrote no text.
        let wrote = writer.wrote_message();
        let record = match &ending {
            Ending::Done(calls) if wrote || !calls.is_empty() => record,
            _ => None,
        };
        // A rejected round, or one of only calls while no tool was offered, ran nothing. Kept,
        // its text would read as the answer above the card, and the card's Retry would ask the
        // model to continue it. What a failed round streamed stays for its card's Retry to
        // continue.
        let closing = match &ending {
            Ending::Done(calls) if calls.is_empty() && agent.answers_a_question() => {
                writer.commit_answer()
            }
            Ending::Done(_) | Ending::Failed(_) | Ending::Compacted | Ending::NoSummary => {
                writer.commit(record)
            }
            Ending::Rejected(_) | Ending::ToolNotOffered => writer.withdraw(),
        };
        for action in closing {
            yield events::action(action);
        }
        let token_usage: Vec<_> = usage
            .map(|usage| events::token_usage(endpoint.model(), usage))
            .into_iter()
            .collect();
        let finish = match ending {
            Ending::Done(calls) => {
                if !calls.is_empty() {
                    yield events::action(events::tool_calls(
                        calls,
                        record.filter(|_| !wrote),
                        &task_stamp,
                    ));
                } else if let Agent::Subagent(session) = &agent
                    && let Some(hop) = command_session::read_after_stop(
                        session,
                        env.clock.now(),
                        &supported_tools,
                    )
                {
                    yield events::action(events::wait_read(
                        session.command_id.clone(),
                        session.call_id.clone(),
                        hop,
                        &task_stamp,
                    ));
                }
                Finish::Done
            }
            Ending::Compacted => Finish::Done,
            Ending::Failed(failure) => {
                log::warn!("Model call to {} failed: {failure:?}", card_context.host);
                Finish::Card(cards::for_failure(failure, &card_context))
            }
            Ending::NoSummary => {
                log::warn!("The compaction call to {} wrote no summary", card_context.host);
                Finish::Card(cards::no_summary(&card_context))
            }
            Ending::Rejected(cause) => {
                log::warn!("The model kept sending rounds that were rejected ({})", cause.kind());
                Finish::Card(cards::rejected_rounds(&cause, &card_context))
            }
            Ending::ToolNotOffered => Finish::Card(cards::tool_not_offered(&card_context)),
        };
        let finish = match finish {
            Finish::Card(card) => Finish::Card(with_fitting_retry(card, only_summarizes)),
            Finish::Done => Finish::Done,
        };
        yield events::finished(finish, token_usage, report(&history, record, window));
    }
}

/// The second `StreamInit`, which pins the conversation, when it is still `pending`.
fn take_pin(pending: &mut Option<String>, ids: &dyn IdSource) -> Option<api::ResponseEvent> {
    let request_id = pending.take()?;
    let token = format!("{HARNESS_CONVERSATION_PREFIX}{}", ids.new_id());
    Some(events::stream_init(token, request_id))
}

/// `messages` as the endpoint takes them: with a note in place of each image once it refused them.
fn as_accepted(messages: Vec<ChatMessage>, images_refused: bool) -> Vec<ChatMessage> {
    images_refused
        .then(|| transcript::without_images(&messages))
        .flatten()
        .unwrap_or(messages)
}

fn log_usage(endpoint: &ResolvedEndpoint, used: Option<Usage>) {
    if let Some(used) = used {
        log::info!(
            "A model call to {} used {} prompt and {} completion tokens",
            endpoint.model(),
            used.input,
            used.output
        );
    }
}

fn add_usage(total: Option<Usage>, more: Option<Usage>) -> Option<Usage> {
    match (total, more) {
        (Some(total), Some(more)) => Some(total + more),
        (total, more) => total.or(more),
    }
}

/// What a stream reports of the conversation whose root holds `history`: the `latest` record, or
/// else the latest one in `history`, against the context `window`.
fn report(
    history: &[api::Message],
    latest: Option<InputUsage>,
    window: u32,
) -> Option<ConversationUsageMetadata> {
    Some(usage::metadata(
        latest.or_else(|| usage::latest(history)),
        compaction::point(history).is_some(),
        window,
    ))
}

/// What a stream that stops before its inputs are written back reports, from the root it found.
fn reported(root: &Root, window: u32) -> Option<ConversationUsageMetadata> {
    match root {
        Root::New => report(&[], None, window),
        Root::Existing { history, .. } => report(history, None, window),
        Root::Missing => None,
    }
}

/// Whose model a stream calls: the main agent's, on the root task, or the subagent's of the open
/// subtask, on the subtask.
enum Agent {
    Main,
    Subagent(Box<CommandSession>),
}

impl Agent {
    /// The subtask's messages, for the subagent.
    fn subtask_history(&self) -> &[api::Message] {
        match self {
            Self::Main => &[],
            Self::Subagent(session) => &session.history,
        }
    }

    /// Whether an answer without a call is all that is asked of it.
    fn answers_a_question(&self) -> bool {
        match self {
            Self::Main => false,
            Self::Subagent(session) => session.cli.mode == CliMode::Query,
        }
    }
}

/// How a model's calls in a request ended.
enum Ending {
    /// With the calls to run, which may be none.
    Done(Vec<(ModelCall, api::message::tool_call::Tool)>),
    Failed(Failure),
    /// The model sent calls that could not run once too often, the last time for this reason.
    Rejected(Cause),
    /// The model answered only with calls while no tool was offered.
    ToolNotOffered,
    /// `/compact` wrote its summary.
    Compacted,
    /// A compaction call answered without any text.
    NoSummary,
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
                    CallStep::Responded => responded = true,
                    CallStep::Delta(delta) => {
                        wrote_output = true;
                        yield CallEvent::Delta(delta);
                    }
                    CallStep::Finished(finished) => outcome = Ok(finished),
                    CallStep::Failed(failure) => outcome = Err(failure),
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
        let window = endpoint::requested_context_window(&request);
        let turn = Turn::from_request(request);
        let reported = reported(&turn.root, window);
        let only_summarizes = turn.wants_only_a_summary();
        let (opening, opened) = open(turn, &env, Reply::Refuse);
        for event in opening {
            yield event;
        }
        let card = match opened {
            Ok(_) => with_fitting_retry(
                cards::for_resolve_error(&error, env.settings_url.as_ref()),
                only_summarizes,
            ),
            Err(refusal) => refusal.card(),
        };
        yield events::finished(Finish::Card(card), Vec::new(), reported);
    }
}

/// `card` with a Retry only where one repeats the request: it resumes the conversation, which
/// answers it and would not compact it again for a request that `only_summarizes`.
fn with_fitting_retry(card: Card, only_summarizes: bool) -> Card {
    if only_summarizes {
        card.without_retry()
    } else {
        card
    }
}

enum Refusal {
    MissingRootTask,
    UnsupportedInput(&'static str),
    /// A resume on a root task that holds no user query, which would call the model on the system
    /// prompt alone.
    NothingToResume,
    /// `/compact` on a root task whose main model answered nothing since the compaction point.
    NothingToCompact,
    /// `/compact` while a subtask watches a running command, when the main model is not called.
    CommandRunning,
}

impl Refusal {
    fn card(&self) -> Card {
        match self {
            Self::MissingRootTask => cards::missing_root_task(),
            Self::UnsupportedInput(kind) => cards::unsupported_input(kind),
            Self::NothingToResume => cards::nothing_to_resume(),
            Self::NothingToCompact => cards::nothing_to_compact(),
            Self::CommandRunning => cards::compact_while_command_runs(),
        }
    }
}

struct Opened {
    stamp: Stamp,
    /// The root task's messages, the written-back inputs included.
    history: Vec<api::Message>,
    next: Next,
    shell: ShellKind,
}

/// What the stream does once its opening actions are out.
enum Next {
    /// Calls the main model on the root task's history.
    CallModel,
    /// Compacts the root task's history, with what the user asked for in particular, and finishes.
    Compact(String),
    /// Calls the model of the subagent that looks after the command of this subtask.
    CallSubagent(Box<CommandSession>),
    /// Finishes without a model call.
    Finish,
}

/// Whether the harness answers a request or refuses it. A refused request only writes its inputs
/// back, a question included: it still opens the subtask the client recorded it in, unless its
/// command has one.
#[derive(Clone, Copy)]
enum Reply {
    Answer,
    Refuse,
}

/// Builds the opening events for `turn` and either what the stream does next or a refusal.
fn open(
    turn: Turn,
    env: &HarnessEnv,
    reply: Reply,
) -> (Vec<api::ResponseEvent>, Result<Opened, Refusal>) {
    let Turn {
        conversation_token,
        root,
        input,
        supported_tools,
        cli_agent_tools,
    } = turn;
    let request_id = env.ids.new_id();
    let declared = DeclaredTools {
        main: &supported_tools,
        cli_agent: &cli_agent_tools,
    };
    let (actions, opened) = prepare(root, input, declared, reply, &request_id, env);
    let conversation_id = conversation_token.unwrap_or_else(|| env.ids.new_id());
    let opening = iter::once(events::stream_init(conversation_id, request_id))
        .chain(actions.into_iter().map(events::action))
        .collect();
    (opening, opened)
}

/// The tools a client declared, as `ToolType` values.
#[derive(Clone, Copy)]
struct DeclaredTools<'a> {
    main: &'a [i32],
    /// Those of the CLI agent, the subagent of a running command.
    cli_agent: &'a [i32],
}

/// The actions that write the request's inputs back and carry out what the request does about a
/// command that runs on (see [`command_session::decide`]), and what the stream does after them. A
/// question that needs a subtask the client cannot hold is refused with nothing written back: what
/// it opened, the harness could not serve.
///
/// Each input goes back to the task the client recorded it under: with a subtask open, the results
/// of its calls and the prompts to it go to the subtask, a question about another command goes to
/// the subtask it opens, and the rest to the root, except for
/// [strays](command_session::drop_strays). In each task a cancel result goes in first for every
/// call that neither the history nor the new results answer, so each call has exactly one; the new
/// results follow, and the queries go in last. The client restores an exchange whose last input is
/// a cancel result as cancelled. A Subagent result that closes the subtask goes into the root ahead
/// of the root's new results, so the model sees it next to its call.
fn prepare(
    root: Root,
    input: TurnInput,
    declared: DeclaredTools,
    reply: Reply,
    request_id: &str,
    env: &HarnessEnv,
) -> (Vec<Action>, Result<Opened, Refusal>) {
    let mut actions = Vec::new();
    let (task_id, mut history, subtasks) = match root {
        Root::New => {
            let task_id = env.ids.new_id();
            actions.push(events::create_root_task(&task_id));
            (task_id, Vec::new(), Vec::new())
        }
        Root::Existing {
            id,
            history,
            subtasks,
        } => (id, history, subtasks),
        Root::Missing => return (actions, Err(Refusal::MissingRootTask)),
    };
    let stamp = Stamp {
        task_id,
        request_id: request_id.to_owned(),
        ids: env.ids.clone(),
        clock: env.clock.clone(),
    };
    // `requested` holds the instructions of `/compact`.
    let (items, context, resume, requested) = match input {
        TurnInput::New { items, context } => (items, context, false, None),
        TurnInput::Resume { context } => {
            if !history.iter().any(compaction::is_prompt) {
                log::debug!("Refusing to resume a conversation that holds no query");
                return (actions, Err(Refusal::NothingToResume));
            }
            (Vec::new(), context, true, None)
        }
        TurnInput::Summarize {
            instructions,
            context,
        } => (Vec::new(), context, false, Some(instructions)),
        TurnInput::Unsupported(kind) => {
            log::debug!("Refusing unsupported input: {kind}");
            return (actions, Err(Refusal::UnsupportedInput(kind)));
        }
    };
    let mut session = CommandSession::find(&history, subtasks);
    let items = command_session::drop_strays(items, &history, session.as_ref());
    if requested.is_some() && session.is_some() {
        log::debug!("Refusing to compact while a command's subtask is open");
        return (actions, Err(Refusal::CommandRunning));
    }
    if requested.is_some() && SincePoint::of(&history).answered().is_empty() {
        log::debug!("Refusing to compact a conversation with nothing answered since the last time");
        return (actions, Err(Refusal::NothingToCompact));
    }
    if command_session::question_without_a_subtask(&items, session.as_ref()).is_some()
        && !command_session::can_watch(declared.main)
    {
        log::debug!("Refusing a question about a command: the client runs no subtask to answer it");
        return (
            actions,
            Err(Refusal::UnsupportedInput("cli_agent_user_query")),
        );
    }
    let decision = match reply {
        // `/compact` comes with no subtask open and brings nothing a command could be waiting for.
        Reply::Answer if requested.is_some() => Decision::CallModel,
        Reply::Answer => command_session::decide(
            &history,
            session.as_ref(),
            if resume {
                command_session::Input::Resume {
                    after_an_end: context.as_deref().is_some_and(names_an_ended_command),
                }
            } else {
                command_session::Input::New(&items)
            },
            env.clock.now(),
            declared.main,
            declared.cli_agent,
        ),
        Reply::Refuse => command_session::decide_refused(&items, session.as_ref(), env.clock.now()),
    };
    // With nothing to store, a call still out is the client's to finish.
    if items.is_empty() && matches!(decision, Decision::Nothing) {
        return (
            actions,
            Ok(Opened {
                stamp,
                history,
                next: Next::Finish,
                shell: ShellKind::Unknown,
            }),
        );
    }
    let mut answered: HashSet<String> = items
        .iter()
        .filter_map(|item| match item {
            NewInput::ToolCallResult { tool_call_id, .. } => Some(tool_call_id.clone()),
            NewInput::UserQuery(_) | NewInput::CommandQuestion(_) => None,
        })
        .collect();
    // The user gave control back after a hand-over: its result comes with that of the read the
    // resume sends.
    if resume && let Some(session) = &session {
        answered.extend(session.unanswered_hand_overs());
    }
    let (to_subtask, items): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| session.as_ref().is_some_and(|session| session.takes(item)));
    let (asked, to_root): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| matches!(item, NewInput::CommandQuestion(_)));
    if let Some(session) = &mut session
        && (!to_subtask.is_empty() || matches!(decision, Decision::Read(_)))
    {
        let stamp = stamp.for_task(session.subtask_id.clone());
        let written = write_back(
            &session.history,
            None,
            to_subtask,
            &answered,
            context.as_deref(),
            &stamp,
        );
        session.history.extend(written.clone());
        actions.push(events::add_messages(&stamp.task_id, written));
    }
    let closing = session.as_ref().and_then(|session| {
        let ending = match &decision {
            Decision::Close(ending)
            | Decision::Open {
                closes: Some(ending),
                ..
            } => ending,
            Decision::Open { closes: None, .. }
            | Decision::CallModel
            | Decision::Read(_)
            | Decision::HandToSubagent
            | Decision::Nothing => return None,
        };
        Some(events::subagent_result(
            session.call_id.clone(),
            &session.close(&history, ending),
            &stamp,
        ))
    });
    let written = write_back(
        &history,
        closing,
        to_root,
        &answered,
        context.as_deref(),
        &stamp,
    );
    if !written.is_empty() {
        history.extend(written.clone());
        actions.push(events::add_messages(&stamp.task_id, written));
    }
    // `decide` reads and hands over only with a subtask open.
    let next = match (decision, session) {
        (Decision::CallModel | Decision::Close(_), _) => match requested {
            Some(instructions) => Next::Compact(instructions),
            None => Next::CallModel,
        },
        (Decision::Nothing, _) | (Decision::Read(_) | Decision::HandToSubagent, None) => {
            Next::Finish
        }
        (Decision::Open { opening, .. }, _) => open_subtask(
            opening,
            asked,
            context.as_deref(),
            &mut history,
            &stamp,
            &mut actions,
        ),
        (Decision::Read(hop), Some(session)) => {
            let subtask = stamp.for_task(session.subtask_id);
            actions.push(events::wait_read(
                session.command_id,
                session.call_id,
                hop,
                &subtask,
            ));
            Next::Finish
        }
        (Decision::HandToSubagent, Some(session)) => Next::CallSubagent(Box::new(session)),
    };
    let shell = session_shell(context.as_deref(), &history);
    (
        actions,
        Ok(Opened {
            stamp,
            history,
            next,
            shell,
        }),
    )
}

/// Opens the subtask `opening` describes under the root, whose history gains the Subagent call,
/// records the question `asked` in it, if any, and either sends the subtask's first read or hands
/// the command to the subagent at once.
fn open_subtask(
    opening: Opening,
    asked: Vec<NewInput>,
    context: Option<&api::InputContext>,
    history: &mut Vec<api::Message>,
    stamp: &Stamp,
    actions: &mut Vec<Action>,
) -> Next {
    let Opening {
        command_id,
        cli,
        read,
    } = opening;
    let mut session = CommandSession {
        call_id: stamp.ids.new_id(),
        subtask_id: stamp.ids.new_id(),
        command_id,
        cli,
        history: Vec::new(),
    };
    let (call, create) = events::open_subtask(&session, stamp);
    history.push(call.clone());
    actions.push(events::add_messages(&stamp.task_id, vec![call]));
    actions.push(create);
    let subtask = stamp.for_task(session.subtask_id.clone());
    if !asked.is_empty() {
        session.history = events::written_back(asked, context, &subtask);
        actions.push(events::add_messages(
            &subtask.task_id,
            session.history.clone(),
        ));
    }
    let Some(hop) = read else {
        return Next::CallSubagent(Box::new(session));
    };
    actions.push(events::wait_read(
        session.command_id,
        session.call_id,
        hop,
        &subtask,
    ));
    Next::Finish
}

/// The messages that record `items` in a task with `history`: a cancel result for each call that
/// neither `history` nor `answered` answers, then `closing`, then the results, then the queries.
fn write_back(
    history: &[api::Message],
    closing: Option<api::Message>,
    items: Vec<NewInput>,
    answered: &HashSet<String>,
    context: Option<&api::InputContext>,
    stamp: &Stamp,
) -> Vec<api::Message> {
    let (results, queries): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| matches!(item, NewInput::ToolCallResult { .. }));
    let unanswered = tool_results::unanswered(history)
        .into_iter()
        .filter(|call| !answered.contains(&call.tool_call_id))
        .collect();
    let mut written = events::cancelled(unanswered, stamp);
    written.extend(closing);
    written.extend(events::written_back(results, context, stamp));
    written.extend(events::written_back(queries, context, stamp));
    log_ignored_context(&written);
    written
}

/// Whether the context of a resume names a command that ended. The client names one only when it
/// resumes by itself, on the end of a command the user held.
#[allow(deprecated)]
fn names_an_ended_command(context: &api::InputContext) -> bool {
    context
        .executed_shell_commands
        .iter()
        .any(|command| command.finished_ts.is_some())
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
