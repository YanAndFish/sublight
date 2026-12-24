//! A command that outlives its snapshot runs under a CLI subtask, as the upstream server runs it: a
//! Subagent call in the root names the subtask, the harness's reads of the command go into the
//! subtask, and the Subagent call's result closes it. The client shows the command as monitored by
//! an agent while the subtask is open. A question the user asks about a command of their own opens
//! such a subtask too. The harness keeps nothing between requests: whether a subtask is open, and
//! what a request does about it, follow from the history the request carries.

mod standing;

use std::time::SystemTime;

use api::LongRunningShellCommandSnapshot;
use api::attachment::Value as AttachmentValue;
use api::message::Message as Kind;
use api::message::tool_call::Tool;
use api::message::tool_call::subagent::Metadata;
use api::message::tool_call_result::Result as Outcome;
use api::run_shell_command_result::Result as Ran;
use serde::{Deserialize, Serialize};
use standing::{News, Standing, Turn};
use warp_multi_agent_api as api;

use crate::chat_completions::wire::PART_SEPARATOR;
use crate::server_data::{self, Cli, CliMode, ServerData};
use crate::tools::cli;
use crate::turn::{CommandQuestion, NewInput};
use crate::wait::{self, Hop};
use crate::{prompt, tool_results, tools};

/// How long the client lets a command run before it returns a snapshot instead of the result.
const SNAPSHOT_AFTER_MS: u64 = 2_000;

/// The key under which the question that opened a subtask holds the command as the client saw it,
/// among the question's attachments: the state the subagent first reads, kept with the question in
/// the subtask so that every later request and a restored conversation rebuild the same input.
pub(crate) const ASKED_ABOUT: &str = "running_command";

/// The subtask that watches a command: the root's Subagent call that no result answers yet.
pub(crate) struct CommandSession {
    /// The protocol `tool_call_id` of the root's Subagent call.
    pub(crate) call_id: String,
    pub(crate) subtask_id: String,
    /// The id of the command's block.
    pub(crate) command_id: String,
    pub(crate) cli: Cli,
    /// The subtask's messages, the inputs written back to it included.
    pub(crate) history: Vec<api::Message>,
}

impl CommandSession {
    /// The subtask that a marked Subagent call of `root` holds open, with its history from
    /// `subtasks`.
    pub(crate) fn find(root: &[api::Message], subtasks: Vec<api::Task>) -> Option<Self> {
        let answered = tool_results::answered(root);
        let (call_id, subtask_id, command_id, cli) = root.iter().rev().find_map(|message| {
            let Some(Kind::ToolCall(call)) = &message.message else {
                return None;
            };
            let Some(Tool::Subagent(subagent)) = &call.tool else {
                return None;
            };
            let Some(Metadata::Cli(watched)) = &subagent.metadata else {
                return None;
            };
            if answered.contains(call.tool_call_id.as_str()) {
                return None;
            }
            let cli = ServerData::read(&message.server_message_data).cli?;
            Some((
                call.tool_call_id.clone(),
                subagent.task_id.clone(),
                watched.command_id.clone(),
                cli,
            ))
        })?;
        let history = subtasks
            .into_iter()
            .find(|task| task.id == subtask_id)
            .map(|task| task.messages)
            .unwrap_or_default();
        Some(Self {
            call_id,
            subtask_id,
            command_id,
            cli,
            history,
        })
    }

    /// Whether `item` goes to the subtask: a result of one of its calls, or a prompt to it.
    pub(crate) fn takes(&self, item: &NewInput) -> bool {
        match item {
            NewInput::UserQuery(_) | NewInput::CommandQuestion(_) => self.is_prompted_by(item),
            NewInput::ToolCallResult { tool_call_id, .. } => {
                call_message(&self.history, tool_call_id).is_some()
            }
        }
    }

    /// Whether `item` is a prompt to the subtask: one the client recorded under it, or a question
    /// about the command it watches.
    fn is_prompted_by(&self, item: &NewInput) -> bool {
        match item {
            NewInput::UserQuery(query) => is_for_cli(query),
            NewInput::CommandQuestion(question) => question.snapshot.command_id == self.command_id,
            NewInput::ToolCallResult { .. } => false,
        }
    }

    /// The Subagent call's result that closes the subtask, with the command as `ending` says, and
    /// with the last text the subagent said as its summary. `root` is the root's history, which
    /// holds the command's `run_shell_command` call when the model ran it.
    pub(crate) fn close(&self, root: &[api::Message], ending: &Ending) -> Payload {
        let mut result = match self.cli.mode {
            CliMode::Wait | CliMode::Interact => {
                let arguments = call_message(root, &self.cli.for_call)
                    .and_then(|call| ServerData::read(&call.server_message_data).model_call)
                    .map(|model_call| model_call.arguments)
                    .unwrap_or_default();
                tools::closed_text(
                    &arguments,
                    outcome(self.first_result(root)),
                    &self.command_id,
                    ending,
                )
            }
            CliMode::Query => tools::asked_text(&self.command_id, ending),
        };
        if let Some(sent) = cli::sent_input(&self.history) {
            result.push_str(PART_SEPARATOR);
            result.push_str(&sent);
        }
        Payload {
            v: 1,
            outcome: ending.outcome(),
            result,
            summary: self.last_text(),
            user_messages: self.user_messages(),
        }
    }

    /// The first result of the command's `run_shell_command` call in `root`: its first snapshot.
    pub(crate) fn first_result<'a>(&self, root: &'a [api::Message]) -> Option<&'a api::Message> {
        root.iter().find(|message| {
            matches!(&message.message, Some(Kind::ToolCallResult(result))
                if result.tool_call_id == self.cli.for_call)
        })
    }

    /// The snapshot the subtask opened on, with the message that holds it: the first result of the
    /// command's call in `root`, or the question that asked about the command.
    pub(crate) fn opened_on<'a>(
        &'a self,
        root: &'a [api::Message],
    ) -> Option<(&'a api::Message, &'a LongRunningShellCommandSnapshot)> {
        match self.cli.mode {
            CliMode::Wait | CliMode::Interact => {
                let first = self.first_result(root)?;
                match outcome(Some(first))? {
                    Outcome::RunShellCommand(api::RunShellCommandResult {
                        result: Some(Ran::LongRunningCommandSnapshot(snapshot)),
                        ..
                    }) => Some((first, snapshot)),
                    _ => None,
                }
            }
            CliMode::Query => self
                .history
                .iter()
                .find_map(|message| Some((message, asked_about(message)?))),
        }
    }

    /// Whether `root` holds a prompt from after the subtask opened. A request that brings one closes
    /// the subtask, unless it is refused: it stores the prompt then, and the next request closes it.
    fn root_was_prompted(&self, root: &[api::Message]) -> bool {
        root.iter()
            .skip_while(|message| !is_call(message, &self.call_id))
            .any(|message| matches!(message.message, Some(Kind::UserQuery(_))))
    }

    /// The protocol ids of the subtask's hand-overs to the user that no result answers yet.
    pub(crate) fn unanswered_hand_overs(&self) -> Vec<String> {
        let answered = tool_results::answered(&self.history);
        self.history
            .iter()
            .filter_map(|message| match &message.message {
                Some(Kind::ToolCall(api::message::ToolCall {
                    tool_call_id,
                    tool: Some(Tool::TransferShellCommandControlToUser(_)),
                })) if !answered.contains(tool_call_id.as_str()) => Some(tool_call_id.clone()),
                _ => None,
            })
            .collect()
    }

    /// The last text the subagent said: that of the last request in which it said any, empty when
    /// it said none.
    fn last_text(&self) -> String {
        let texts = |message: &'_ api::Message| match &message.message {
            Some(Kind::AgentOutput(output)) if !output.text.is_empty() => Some(output.text.clone()),
            _ => None,
        };
        let Some(last) = self
            .history
            .iter()
            .rev()
            .find(|message| texts(message).is_some())
        else {
            return String::new();
        };
        let said: Vec<_> = self
            .history
            .iter()
            .filter(|message| message.request_id == last.request_id)
            .filter_map(texts)
            .collect();
        said.join(PART_SEPARATOR)
    }

    /// What the user said in the subtask, in order, with what they attached, without the prompts
    /// that hold nothing.
    fn user_messages(&self) -> Vec<String> {
        self.history
            .iter()
            .filter_map(|message| {
                let Some(Kind::UserQuery(query)) = &message.message else {
                    return None;
                };
                Some(prompt::said_to_subagent(query)).filter(|said| !said.trim().is_empty())
            })
            .collect()
    }
}

/// What a request brings, as the decision reads it.
pub(crate) enum Input<'a> {
    /// The new inputs, without the [strays](drop_strays); none are left when the request brought
    /// nothing else.
    New(&'a [NewInput]),
    /// `after_an_end` when the client resumed by itself because a command the user held ended,
    /// rather than for the user.
    Resume { after_an_end: bool },
}

/// What one request does about a command that runs on.
pub(crate) enum Decision {
    /// Call the main model on the root's history.
    CallModel,
    /// Open a subtask for the command a `run_shell_command` call left running, or for the command a
    /// question asks about.
    Open {
        opening: Opening,
        /// How the command of the subtask still open came out, which closes that one first.
        closes: Option<Ending>,
    },
    /// Send a read of the command in the open subtask.
    Read(Hop),
    /// Close the subtask, then call the main model. The root's inputs follow the close.
    Close(Ending),
    /// Hand the subtask to its subagent.
    HandToSubagent,
    /// Write the inputs back and do nothing else.
    Nothing,
}

/// What a new subtask starts from.
pub(crate) struct Opening {
    pub(crate) command_id: String,
    pub(crate) cli: Cli,
    /// The subtask's first read, or `None` when there is nothing to wait for and the subagent takes
    /// the command over at once, on the snapshot that opened the subtask.
    pub(crate) read: Option<Hop>,
}

/// What the subtask saw of its command when it closed.
pub(crate) enum Ending {
    /// The command ended, as the read that saw it end returned.
    Ended(api::ShellCommandFinished),
    /// The read found no such command or could not read it; `None` when it returned no result.
    Gone(Option<api::ShellCommandError>),
    /// The subtask closed without seeing how the command came out.
    Unseen,
}

impl Ending {
    fn outcome(&self) -> PayloadOutcome {
        match self {
            Self::Ended(_) => PayloadOutcome::Ended,
            Self::Gone(_) => PayloadOutcome::Gone,
            Self::Unseen => PayloadOutcome::Unseen,
        }
    }
}

/// The Subagent call's result: what the root needs of the subtask once it is closed, since a
/// closed subtask no longer travels with the requests.
#[derive(Serialize, Deserialize)]
pub(crate) struct Payload {
    pub(crate) v: u32,
    pub(crate) outcome: PayloadOutcome,
    /// What the main model reads for the command, rendered once, as the subtask closed.
    pub(crate) result: String,
    /// The last text the subagent said; empty without one.
    #[serde(default)]
    pub(crate) summary: String,
    /// What the user said in the subtask, in order.
    #[serde(default)]
    pub(crate) user_messages: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PayloadOutcome {
    Ended,
    Gone,
    Unseen,
}

impl Payload {
    /// The payload `text` holds, or `None` when the harness did not write it.
    pub(crate) fn read(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("the payload holds only strings and integers")
    }
}

/// What the request does, given the root's history, the subtask open in it, the new input, and the
/// tools the client declared for the main agent and for the CLI agent. A subtask opens only where
/// the client can run its read, and one that the subagent takes over at once only where the client
/// lets the subagent read the command too. A question about a command that no open subtask watches
/// opens one that the subagent answers at once, on what the question shows of the command, and
/// closes the one still open. The caller refuses such a question where the client
/// [cannot watch](can_watch) a command; [`decide_refused`] says what a refused request does.
///
/// With no subtask open, news of a command whose subtask has closed calls the main model only when
/// it has yet to answer what the root holds: the close told it how the command came out.
///
/// With a subtask open, the request does what its [`Standing`] calls for, whether this request or an
/// earlier one that failed or was refused brought it there. A command that is over closes the
/// subtask. So does a prompt the client recorded under the root, which means that the command is no
/// longer watched. Nothing else closes it while the command may still run.
///
/// The command's state then goes to the one whose turn it is. The harness waits on while the wait
/// lasts, and reads the command on after the subagent stopped. The subagent takes over once the wait
/// is up, and as soon as the user asks for it, with a prompt to the subtask or by checking the
/// command before the read's time. It is nobody's once the subagent answered a question, until the
/// next prompt. Without a state to act on, a prompt to the subtask and a resume ask for one: at
/// once, or by waiting on when it is still the harness's turn and the wait is not up. So does a
/// [late](News::Late) result, since the subagent's model input shows only the first result of a
/// call, and since every call still out got its cancel when it came.
///
/// A client that gives the subagent no read has it called only for a prompt to the subtask, and the
/// harness reads on otherwise. Three things stop the reading with the subtask left open: a read that
/// comes back long before its time for no reason, while it is not the subagent's turn; a read whose
/// result is no read; and a client that no longer declares the read. The subagent then answers a
/// prompt on the state it last saw.
pub(crate) fn decide(
    root: &[api::Message],
    session: Option<&CommandSession>,
    input: Input,
    now: SystemTime,
    supported_tools: &[i32],
    cli_agent_tools: &[i32],
) -> Decision {
    let now_ms = server_data::to_millis(now);
    let declares = |tool: api::ToolType| supported_tools.contains(&(tool as i32));
    let can_read = declares(api::ToolType::ReadShellCommandOutput);
    if let Input::New(items) = &input
        && let Some(open) = open_for_a_question(items, session, now_ms)
    {
        return open;
    }
    let Some(session) = session else {
        let items = match input {
            Input::New(items) => items,
            Input::Resume { after_an_end: true } => &[],
            Input::Resume {
                after_an_end: false,
            } => return Decision::CallModel,
        };
        if items.is_empty() {
            return if awaits_the_main_model(root) {
                Decision::CallModel
            } else {
                Decision::Nothing
            };
        }
        return match opening(root, items, now_ms) {
            Some(opening)
                if can_read
                    && declares(api::ToolType::Subagent)
                    && (opening.read.is_some() || cli::can_read(cli_agent_tools)) =>
            {
                Decision::Open {
                    opening,
                    closes: None,
                }
            }
            Some(_) | None => Decision::CallModel,
        };
    };
    let (items, resumes) = match input {
        Input::New(items) => (items, false),
        Input::Resume { .. } => (&[][..], true),
    };
    let is_prompted = items.iter().any(|item| session.is_prompted_by(item));
    let prompts_the_root = items
        .iter()
        .any(|item| matches!(item, NewInput::UserQuery(query) if !is_for_cli(query)));
    let standing = Standing::of(session, items, now_ms);
    if let Some(ending) = standing.over {
        return Decision::Close(ending);
    }
    if prompts_the_root || session.root_was_prompted(root) {
        log::debug!("Closing a command's subtask on a prompt the client recorded under the root");
        return Decision::Close(Ending::Unseen);
    }
    let deadline_ms = session.cli.deadline_ms;
    let hop = match (standing.news, standing.turn) {
        (None, _) if !resumes && !is_prompted => return Decision::Nothing,
        (Some(News::Late | News::Early | News::Fresh), Turn::Answered) => return Decision::Nothing,
        (Some(News::Late | News::Fresh), Turn::Stopped) => {
            wait::after_subagent_stopped(deadline_ms, now_ms)
        }
        (None | Some(News::Late), Turn::Harness) => {
            wait::next(deadline_ms, now_ms).unwrap_or_else(|| wait::at_once(deadline_ms, now_ms))
        }
        (None | Some(News::Late), Turn::Due | Turn::Subagent | Turn::Stopped)
        | (None, Turn::Answered) => wait::at_once(deadline_ms, now_ms),
        (Some(News::Early | News::Fresh), Turn::Subagent) => return Decision::HandToSubagent,
        (Some(News::Early | News::Fresh), Turn::Due) if cli::can_read(cli_agent_tools) => {
            return Decision::HandToSubagent;
        }
        (Some(News::Early), Turn::Harness | Turn::Due | Turn::Stopped) => {
            log::debug!("Stopped reading a command: a read came back long before its time");
            return Decision::Nothing;
        }
        (Some(News::Fresh), Turn::Harness | Turn::Due) => wait::next(deadline_ms, now_ms)
            .unwrap_or_else(|| wait::past_deadline(deadline_ms, now_ms)),
    };
    if !can_read && is_prompted {
        return Decision::HandToSubagent;
    }
    if !can_read {
        log::debug!("Stopped reading a command: the client no longer declares its read");
        return Decision::Nothing;
    }
    Decision::Read(hop)
}

/// `items` without the results of calls that neither `root` nor the open subtask holds. Such a call
/// was made in a subtask that closed since, and a closed subtask no longer travels with the
/// requests: its Subagent result says all the main model hears of the command, and no model input
/// could show a result without its call.
pub(crate) fn drop_strays(
    mut items: Vec<NewInput>,
    root: &[api::Message],
    session: Option<&CommandSession>,
) -> Vec<NewInput> {
    items.retain(|item| {
        let NewInput::ToolCallResult { tool_call_id, .. } = item else {
            return true;
        };
        let is_known = call_message(root, tool_call_id).is_some()
            || session.is_some_and(|session| session.takes(item));
        if !is_known {
            log::debug!("Dropped the result of a call of a subtask that has closed");
        }
        is_known
    });
    items
}

/// Whether `root` ends in something the main model has yet to answer, rather than in its answer or
/// in a call it sent.
fn awaits_the_main_model(root: &[api::Message]) -> bool {
    root.iter()
        .rev()
        .find_map(|message| match &message.message {
            Some(Kind::UserQuery(_) | Kind::ToolCallResult(_)) => Some(true),
            Some(Kind::AgentOutput(_) | Kind::ToolCall(_)) => Some(false),
            _ => None,
        })
        .unwrap_or_default()
}

/// The read the harness sends at `now`, as the stream ends, after the subagent of `session` stopped
/// by answering without a call, for a client that declared `supported_tools` for the main agent. In
/// a subtask that waits for its command, such an answer most often comes from a model that forgot
/// its call: the command stays watched until it ends, so that the main agent hears how it came out.
/// Where the subagent interacts with the command, the answer says the command is ready for the user,
/// whose next prompt must reach the subagent at once: no read follows. Nor does one follow the
/// answer to a question.
pub(crate) fn read_after_stop(
    session: &CommandSession,
    now: SystemTime,
    supported_tools: &[i32],
) -> Option<Hop> {
    let can_read = supported_tools.contains(&(api::ToolType::ReadShellCommandOutput as i32));
    match session.cli.mode {
        CliMode::Wait => can_read.then(|| {
            wait::after_subagent_stopped(session.cli.deadline_ms, server_data::to_millis(now))
        }),
        CliMode::Interact | CliMode::Query => None,
    }
}

/// Whether a client that declared `supported_tools` for the main agent can hold a command under a
/// subtask: that takes the Subagent call and the harness's reads.
pub(crate) fn can_watch(supported_tools: &[i32]) -> bool {
    [
        api::ToolType::Subagent,
        api::ToolType::ReadShellCommandOutput,
    ]
    .iter()
    .all(|tool| supported_tools.contains(&(*tool as i32)))
}

/// What a request the harness refuses at `now`, with the new inputs `items`, does about a command.
/// A question that needs a subtask still opens it, where the client recorded it and keeps the card,
/// so the command stays watched and the next prompt about it reaches that subtask. Any other
/// refused request does nothing about a command.
pub(crate) fn decide_refused(
    items: &[NewInput],
    session: Option<&CommandSession>,
    now: SystemTime,
) -> Decision {
    open_for_a_question(items, session, server_data::to_millis(now)).unwrap_or(Decision::Nothing)
}

/// The question among `items` about a command that `session`, the open subtask, does not watch.
pub(crate) fn question_without_a_subtask<'a>(
    items: &'a [NewInput],
    session: Option<&CommandSession>,
) -> Option<&'a CommandQuestion> {
    items.iter().find_map(|item| match item {
        NewInput::CommandQuestion(question)
            if !session.is_some_and(|session| session.is_prompted_by(item)) =>
        {
            Some(question.as_ref())
        }
        NewInput::CommandQuestion(_) | NewInput::UserQuery(_) | NewInput::ToolCallResult { .. } => {
            None
        }
    })
}

/// The subtask to open at `now_ms` for a [question without one](question_without_a_subtask). The
/// client asks about the command that runs in its terminal, so the one `session` watches is over.
fn open_for_a_question(
    items: &[NewInput],
    session: Option<&CommandSession>,
    now_ms: u64,
) -> Option<Decision> {
    let question = question_without_a_subtask(items, session)?;
    Some(Decision::Open {
        opening: asked(question, now_ms),
        closes: session.map(|session| {
            Standing::of(session, items, now_ms)
                .over
                .unwrap_or(Ending::Unseen)
        }),
    })
}

/// The subtask to open, at `now_ms`, for the command `question` asks about. The subagent answers
/// at once, on the snapshot the question carries.
fn asked(question: &CommandQuestion, now_ms: u64) -> Opening {
    Opening {
        command_id: question.snapshot.command_id.clone(),
        cli: Cli {
            for_call: question.for_call.clone(),
            mode: CliMode::Query,
            command: question.command.clone(),
            task: String::new(),
            expected_seconds: None,
            started_ms: now_ms,
            deadline_ms: now_ms,
        },
        read: None,
    }
}

/// The snapshot `message` holds when it is the question that opened a subtask.
fn asked_about(message: &api::Message) -> Option<&LongRunningShellCommandSnapshot> {
    let Some(Kind::UserQuery(query)) = &message.message else {
        return None;
    };
    match &query.referenced_attachments.get(ASKED_ABOUT)?.value {
        Some(AttachmentValue::RunningShellCommand(command)) => command.snapshot.as_ref(),
        _ => None,
    }
}

/// The subtask to open for a `run_shell_command` call of the model that came back still running,
/// for the first time, in a request without a prompt: a prompt goes to the model with the snapshot.
/// A command the model ran interactively goes to the subagent at once, and so does one whose wait
/// would last less than a second.
fn opening(root: &[api::Message], items: &[NewInput], now_ms: u64) -> Option<Opening> {
    if items
        .iter()
        .any(|item| matches!(item, NewInput::UserQuery(_)))
    {
        return None;
    }
    first_results(root, items)
        .into_iter()
        .find_map(|(call, outcome)| {
            let Outcome::RunShellCommand(ran) = outcome else {
                return None;
            };
            let Some(Ran::LongRunningCommandSnapshot(snapshot)) = &ran.result else {
                return None;
            };
            let Some(Kind::ToolCall(api::message::ToolCall {
                tool_call_id,
                tool: Some(Tool::RunShellCommand(run)),
            })) = &call.message
            else {
                return None;
            };
            let model_call = ServerData::read(&call.server_message_data).model_call?;
            if snapshot.command_id.is_empty() {
                return None;
            }
            let (mode, task, deadline_ms, read) =
                match tools::interactive_task(&model_call.arguments) {
                    Some(task) => (CliMode::Interact, task, now_ms, None),
                    None => {
                        // The wait starts when the first snapshot arrives, not when the call was
                        // sent: the call may have waited on its confirmation card for minutes.
                        let expected = tools::expected_duration(&model_call.arguments);
                        let deadline_ms = now_ms.saturating_add(
                            u64::try_from(expected.as_millis()).unwrap_or(u64::MAX),
                        );
                        let read = wait::next(deadline_ms, now_ms);
                        (CliMode::Wait, String::new(), deadline_ms, read)
                    }
                };
            let command = if ran.command.is_empty() {
                run.command.clone()
            } else {
                ran.command.clone()
            };
            Some(Opening {
                command_id: snapshot.command_id.clone(),
                cli: Cli {
                    for_call: tool_call_id.clone(),
                    mode,
                    command,
                    task,
                    expected_seconds: tools::expected_seconds(&model_call.arguments),
                    started_ms: now_ms.saturating_sub(SNAPSHOT_AFTER_MS),
                    deadline_ms,
                },
                read,
            })
        })
}

/// The results among `items` that answer a call in `history` that nothing answered before, each
/// with the message of its call. A later result of a call moves nothing: only the first one is ever
/// read.
fn first_results<'a>(
    history: &'a [api::Message],
    items: &'a [NewInput],
) -> Vec<(&'a api::Message, &'a Outcome)> {
    let mut answered = tool_results::answered(history);
    items
        .iter()
        .filter_map(|item| {
            let NewInput::ToolCallResult {
                tool_call_id,
                result,
            } = item
            else {
                return None;
            };
            if !answered.insert(tool_call_id.as_str()) {
                return None;
            }
            Some((call_message(history, tool_call_id)?, result.as_ref()))
        })
        .collect()
}

fn call_message<'a>(history: &'a [api::Message], tool_call_id: &str) -> Option<&'a api::Message> {
    history
        .iter()
        .find(|message| is_call(message, tool_call_id))
}

fn is_call(message: &api::Message, tool_call_id: &str) -> bool {
    matches!(&message.message, Some(Kind::ToolCall(call)) if call.tool_call_id == tool_call_id)
}

fn outcome(result: Option<&api::Message>) -> Option<&Outcome> {
    let Some(Kind::ToolCallResult(result)) = &result?.message else {
        return None;
    };
    result.result.as_ref()
}

/// Whether the client recorded `query` under the subtask: it names the CLI agent then.
fn is_for_cli(query: &api::request::input::UserQuery) -> bool {
    query.intended_agent() == api::AgentType::Cli
}
