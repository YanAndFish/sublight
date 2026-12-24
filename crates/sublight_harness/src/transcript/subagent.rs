//! The model input of the subagent that looks after a command under a CLI subtask, rebuilt from
//! the stored messages alone, as the main agent's is.

use std::collections::{HashMap, HashSet};
use std::ptr;
use std::time::{Duration, SystemTime};

use api::message::Message as Kind;
use api::message::tool_call::Tool;
use warp_multi_agent_api as api;

use super::{Walk, alternate, outcome};
use crate::chat_completions::wire::ChatMessage;
use crate::command_session::CommandSession;
use crate::server_data::{Cli, ServerData};
use crate::tools::cli::{self, CommandState, Timers};

/// The subagent's model input: the system message, then a user message with its task and the
/// command, then the subtask in order. The user's prompts are user messages; the subagent's text,
/// reasoning and calls are assistant messages, each call followed by a `tool` message with the text
/// of its first result. The reads the harness sent are no calls: the latest of those that came
/// back since the subagent's last output shows the command's state in a user message before its
/// next output, or before the model is called; with none before its first output, the snapshot
/// that opened the subtask does. Adjacent user messages join, and so do adjacent assistant ones.
///
/// Times come from the stored messages and the subtask's marker, so a later request's input repeats
/// an earlier one's and a restored conversation rebuilds the same input.
pub(crate) fn subagent_messages(
    system_prompt: String,
    root: &[api::Message],
    session: &CommandSession,
) -> Vec<ChatMessage> {
    let history = &session.history;
    let mut results: HashMap<&str, &api::Message> = HashMap::new();
    let mut reads = HashSet::new();
    for message in history {
        match &message.message {
            Some(Kind::ToolCallResult(result)) => {
                results.entry(&result.tool_call_id).or_insert(message);
            }
            Some(Kind::ToolCall(call))
                if ServerData::read(&message.server_message_data)
                    .wait
                    .is_some() =>
            {
                reads.insert(call.tool_call_id.as_str());
            }
            _ => {}
        }
    }
    let is_first = |message: &api::Message, tool_call_id: &str| {
        results
            .get(tool_call_id)
            .is_some_and(|first| ptr::eq(*first, message))
    };
    let opening = session.first_result(root);
    let timeline = Timeline::new(opening, history, &is_first);
    let state = |message: &api::Message, snapshot: &api::LongRunningShellCommandSnapshot| {
        cli::state_text(snapshot, &timeline.timers(message, &session.cli))
    };
    // What the subagent reads of the command before its first output when no read came back.
    let first_state = || Some(state(opening?, opened_on(opening?)?));
    let read_follows = read_follows(history, &reads, &is_first);
    let mut walk = Walk::new(system_prompt);
    walk.user(cli::task_text(&session.cli).into());
    // The state the latest read shows since the subagent's last output.
    let mut pending: Option<String> = None;
    let mut spoke = false;
    let mut skipped = 0;
    for message in history {
        let Some(kind) = &message.message else {
            skipped += 1;
            continue;
        };
        if speaks(message) {
            let shown = pending
                .take()
                .or_else(|| (!spoke).then(first_state).flatten());
            if let Some(shown) = shown {
                walk.user(shown.into());
            }
            spoke = true;
        }
        match kind {
            Kind::UserQuery(query) if query.query.trim().is_empty() => {}
            Kind::UserQuery(query) => walk.user(query.query.clone().into()),
            Kind::AgentOutput(output) if output.text.is_empty() => {}
            Kind::AgentOutput(output) => walk.output(message, &output.text),
            Kind::AgentReasoning(reasoning) => walk.reasoning(message, &reasoning.reasoning),
            Kind::ToolCall(call) => {
                let Some(model_call) = ServerData::read(&message.server_message_data).model_call
                else {
                    if !reads.contains(call.tool_call_id.as_str()) {
                        skipped += 1;
                    }
                    continue;
                };
                let result = results.get(call.tool_call_id.as_str()).copied();
                let text = cli::result_text(
                    &model_call,
                    outcome(result),
                    |snapshot| result.map_or_else(String::new, |result| state(result, snapshot)),
                    read_follows.contains(call.tool_call_id.as_str()),
                );
                walk.call(message, model_call, text, Vec::new());
            }
            // The result of a call of the subagent follows the call, which carries it.
            Kind::ToolCallResult(result) if reads.contains(result.tool_call_id.as_str()) => {
                if is_first(message, &result.tool_call_id)
                    && let Some(CommandState::Running(snapshot)) =
                        outcome(Some(message)).and_then(cli::command_state)
                {
                    pending = Some(state(message, snapshot));
                }
            }
            Kind::ToolCallResult(_) => {}
            Kind::ServerEvent(_)
            | Kind::SystemQuery(_)
            | Kind::UpdateTodos(_)
            | Kind::Summarization(_)
            | Kind::CodeReview(_)
            | Kind::UpdateReviewComments(_)
            | Kind::WebSearch(_)
            | Kind::WebFetch(_)
            | Kind::DebugOutput(_)
            | Kind::ArtifactEvent(_)
            | Kind::InvokeSkill(_)
            | Kind::MessagesReceivedFromAgents(_)
            | Kind::ModelUsed(_)
            | Kind::EventsFromAgents(_)
            | Kind::PassiveSuggestionResult(_)
            | Kind::OrchestrationConfigSnapshot(_)
            | Kind::RequestMetadata(_) => skipped += 1,
        }
    }
    if let Some(shown) = pending.or_else(|| (!spoke).then(first_state).flatten()) {
        walk.user(shown.into());
    }
    if skipped > 0 {
        log::debug!("Left {skipped} stored message(s) out of the subagent's model input");
    }
    alternate(walk.finish())
}

/// Whether `message` is output of the subagent: text, reasoning or one of its calls.
fn speaks(message: &api::Message) -> bool {
    match &message.message {
        Some(Kind::AgentOutput(output)) => !output.text.is_empty(),
        Some(Kind::AgentReasoning(_)) => true,
        Some(Kind::ToolCall(_)) => ServerData::read(&message.server_message_data)
            .model_call
            .is_some(),
        _ => false,
    }
}

/// The snapshot that the command's call returned, which opened the subtask.
fn opened_on(opening: &api::Message) -> Option<&api::LongRunningShellCommandSnapshot> {
    match outcome(Some(opening))? {
        api::message::tool_call_result::Result::RunShellCommand(api::RunShellCommandResult {
            result:
                Some(api::run_shell_command_result::Result::LongRunningCommandSnapshot(snapshot)),
            ..
        }) => Some(snapshot),
        _ => None,
    }
}

/// The subagent's hand-overs to the user after which, before the subagent's next output, a read
/// of the harness came back with the command's state.
fn read_follows<'a>(
    history: &'a [api::Message],
    reads: &HashSet<&str>,
    is_first: &impl Fn(&api::Message, &str) -> bool,
) -> HashSet<&'a str> {
    let mut awaiting = Vec::new();
    let mut followed = HashSet::new();
    for message in history {
        if speaks(message) {
            awaiting.clear();
        }
        match &message.message {
            Some(Kind::ToolCall(api::message::ToolCall {
                tool_call_id,
                tool: Some(Tool::TransferShellCommandControlToUser(_)),
            })) if speaks(message) => awaiting.push(tool_call_id.as_str()),
            Some(Kind::ToolCallResult(result))
                if reads.contains(result.tool_call_id.as_str())
                    && is_first(message, &result.tool_call_id)
                    && matches!(
                        outcome(Some(message)).and_then(cli::command_state),
                        Some(CommandState::Running(_))
                    ) =>
            {
                followed.extend(awaiting.drain(..));
            }
            _ => {}
        }
    }
    followed
}

/// Each snapshot of the command in the order it arrived: the one that opened the subtask, then the
/// first result of each call in the subtask that holds one.
struct Timeline<'a> {
    points: Vec<(&'a api::Message, String)>,
}

impl<'a> Timeline<'a> {
    fn new(
        opening: Option<&'a api::Message>,
        history: &'a [api::Message],
        is_first: &impl Fn(&api::Message, &str) -> bool,
    ) -> Self {
        let opened = opening.and_then(|message| Some((message, opened_on(message)?)));
        let later = history.iter().filter_map(|message| {
            let Some(Kind::ToolCallResult(result)) = &message.message else {
                return None;
            };
            if !is_first(message, &result.tool_call_id) {
                return None;
            }
            match outcome(Some(message)).and_then(cli::command_state) {
                Some(CommandState::Running(snapshot)) => Some((message, snapshot)),
                _ => None,
            }
        });
        Self {
            points: opened
                .into_iter()
                .chain(later)
                .map(|(message, snapshot)| (message, cli::unmarked_output(snapshot)))
                .collect(),
        }
    }

    /// The timers of the snapshot `at` holds, of the command `cli` describes: how long it had run
    /// then, and how long its output had at least stayed the same: since the earliest snapshot of
    /// the unbroken run of snapshots, ending at this one, that show the same output. Nothing when
    /// the run is this snapshot alone: between two looks, the output may have changed at any time.
    /// Snapshots that one request brought are one look, whatever their order.
    fn timers(&self, at: &api::Message, cli: &Cli) -> Timers {
        let time = |message: &api::Message| SystemTime::try_from(message.timestamp?).ok();
        let started = SystemTime::UNIX_EPOCH + Duration::from_millis(cli.started_ms);
        let unchanged = self
            .points
            .iter()
            .position(|(message, _)| ptr::eq(*message, at))
            .and_then(|index| {
                let screen = &self.points[index].1;
                let same_look = |message: &api::Message| message.request_id == at.request_id;
                if self
                    .points
                    .iter()
                    .any(|(message, shown)| same_look(message) && shown != screen)
                {
                    return None;
                }
                let since = self.points[..index]
                    .iter()
                    .rev()
                    .skip_while(|(message, _)| same_look(message))
                    .take_while(|(_, earlier)| earlier == screen)
                    .last()?
                    .0;
                time(at)?.duration_since(time(since)?).ok()
            });
        Timers {
            running: time(at).and_then(|at| at.duration_since(started).ok()),
            expected: cli.expected_seconds.map(Duration::from_secs),
            unchanged,
        }
    }
}
