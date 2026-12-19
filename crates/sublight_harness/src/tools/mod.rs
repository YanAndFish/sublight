//! The tools the model can call. Each tool lives in a file of its own and is listed in [`TOOLS`];
//! a request offers the ones the client declared in it.

mod ask_user_question;
pub(crate) mod cli;
mod command_guard;
mod command_results;
mod create_file;
mod edit_files;
mod edit_results;
mod file_glob;
mod grep;
mod read_command_output;
mod read_files;
mod run_shell_command;

use std::collections::HashSet;

use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
pub(crate) use command_guard::Refusal;
pub(crate) use run_shell_command::{
    asked_text, closed_text, expected_duration, expected_seconds, interactive_task, waited_text,
};
use serde_json::{Map, Value};
use warp_multi_agent_api as api;

use crate::chat_completions::client::StreamedCall;
use crate::chat_completions::wire::{FinishReason, Image, ToolDefinition};
use crate::server_data::ModelCall;
use crate::shell_guard::ShellKind;
use crate::{CommandSplitter, IdSource};

/// What the model reads for a call that has no result: the client sends none for a call the user
/// cancelled or rejected.
pub(crate) const CANCELLED: &str = "The call was cancelled and did not run.";

/// The [`Tool::no_result`] of a tool whose calls without a result did not run.
fn not_run(_: &Map<String, Value>) -> String {
    CANCELLED.to_owned()
}

const NOT_RUN_WITH_THE_BATCH: &str =
    "Not run: another call in this batch was refused, so no call in it ran. Send this call again.";

const CUT_OFF: &str = "Error: your response reached its output token limit, so this call may be \
                       cut off. It was not run. Send it again.";

pub(crate) struct Tool {
    /// The name the model calls the tool by.
    pub(crate) name: &'static str,
    /// The tool the client declares for this one to be offered.
    pub(crate) declared_as: api::ToolType,
    /// Whether a batch may hold no more than one call of this tool.
    pub(crate) one_per_batch: bool,
    pub(crate) description: &'static str,
    /// The JSON schema of the arguments.
    pub(crate) parameters: fn() -> Value,
    /// The protocol action for the arguments, or what is wrong with them.
    pub(crate) parse: fn(&Map<String, Value>) -> Result<Action, String>,
    /// The text the model reads for the result of a call with these arguments, or `None` for a
    /// result of another tool. The arguments are empty when the stored ones are no JSON object.
    pub(crate) render: fn(&Outcome, &Map<String, Value>) -> Option<String>,
    /// The text the model reads for a call with these arguments that has no result.
    pub(crate) no_result: fn(&Map<String, Value>) -> String,
}

const TOOLS: &[Tool] = &[
    read_files::TOOL,
    grep::TOOL,
    file_glob::TOOL,
    run_shell_command::TOOL,
    read_command_output::TOOL,
    edit_files::TOOL,
    create_file::TOOL,
    ask_user_question::TOOL,
];

/// The tools a request with `supported_tools` offers, in a fixed order.
pub(crate) fn offered(supported_tools: &[i32]) -> Vec<&'static Tool> {
    TOOLS
        .iter()
        .filter(|tool| supported_tools.contains(&(tool.declared_as as i32)))
        .collect()
}

pub(crate) fn definitions(offered: &[&Tool]) -> Vec<ToolDefinition> {
    offered
        .iter()
        .map(|tool| ToolDefinition {
            name: tool.name,
            description: tool.description,
            parameters: (tool.parameters)(),
        })
        .collect()
}

/// The streamed calls, each with an id no other call of the conversation has: an empty id, or one
/// in `taken`, is replaced by the next id from `ids` that is not in `taken` either. Some servers
/// number calls from `call_0` in every response, and strict ones refuse a request that repeats an
/// id. `taken` holds the ids already given to calls and gains those of `streamed`. Empty arguments
/// become `{}`: some servers send them for a call without any, and strict ones refuse them in a
/// later request.
pub(crate) fn model_calls(
    streamed: Vec<StreamedCall>,
    taken: &mut HashSet<String>,
    ids: &dyn IdSource,
) -> Vec<ModelCall> {
    streamed
        .into_iter()
        .map(|call| {
            let mut id = call.id;
            while id.is_empty() || taken.contains(&id) {
                id = ids.new_id();
            }
            taken.insert(id.clone());
            let arguments = if call.arguments.trim().is_empty() {
                "{}".to_owned()
            } else {
                call.arguments
            };
            ModelCall {
                id,
                name: call.name,
                arguments,
            }
        })
        .collect()
}

/// A round whose calls cannot run.
#[derive(Debug)]
pub(crate) struct Rejected {
    /// For each call, in order, the text the model reads instead of a result.
    pub(crate) texts: Vec<String>,
    pub(crate) cause: Cause,
}

/// Why a round's calls cannot run, as the card that ends a request after too many such rounds
/// tells the user.
#[derive(Debug)]
pub(crate) enum Cause {
    /// A call was malformed, named a tool that was not offered, or was cut off.
    UnusableCalls,
    /// A command was refused: the first refused one, when the round held several.
    Refused(Refusal),
}

impl Cause {
    /// A stable name for logs and card codes.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::UnusableCalls => "unusable_tool_calls",
            Self::Refused(refusal) => refusal.kind(),
        }
    }
}

/// Why one call cannot run.
enum Problem {
    /// What the model reads about its malformed call.
    Unusable(String),
    Refused(Refusal),
}

/// The actions for `calls`, in order, when every call can run; otherwise what the model reads
/// for each call and why the round cannot run. A command is refused when it would end or break
/// the user's shell session, a session of `shell`, or when `splitter` finds no command in it.
pub(crate) fn check(
    offered: &[&Tool],
    calls: &[ModelCall],
    finish_reason: Option<FinishReason>,
    shell: ShellKind,
    splitter: &dyn CommandSplitter,
) -> Result<Vec<Action>, Rejected> {
    let mut called_once = HashSet::new();
    let checked: Vec<_> = calls
        .iter()
        .map(|call| {
            check_one(
                offered,
                call,
                finish_reason,
                shell,
                splitter,
                &mut called_once,
            )
        })
        .collect();
    if checked.iter().all(Result::is_ok) {
        return Ok(checked.into_iter().flatten().collect());
    }
    let cause = checked
        .iter()
        .find_map(|checked| match checked {
            Err(Problem::Refused(refusal)) => Some(Cause::Refused(refusal.clone())),
            Err(Problem::Unusable(_)) | Ok(_) => None,
        })
        .unwrap_or(Cause::UnusableCalls);
    let texts = checked
        .into_iter()
        .map(|checked| match checked {
            Ok(_) => NOT_RUN_WITH_THE_BATCH.to_owned(),
            Err(Problem::Unusable(text)) => text,
            Err(Problem::Refused(refusal)) => command_guard::text(&refusal, shell),
        })
        .collect();
    Err(Rejected { texts, cause })
}

/// The action for `call`, or why it cannot run. `called_once` holds the [`Tool::one_per_batch`]
/// tools the batch called before.
fn check_one(
    offered: &[&Tool],
    call: &ModelCall,
    finish_reason: Option<FinishReason>,
    shell: ShellKind,
    splitter: &dyn CommandSplitter,
    called_once: &mut HashSet<&'static str>,
) -> Result<Action, Problem> {
    if finish_reason == Some(FinishReason::Length) {
        return Err(Problem::Unusable(CUT_OFF.to_owned()));
    }
    let Some(tool) = offered.iter().find(|tool| tool.name == call.name) else {
        let names: Vec<_> = offered.iter().map(|tool| tool.name).collect();
        return Err(Problem::Unusable(unknown_tool(&call.name, &names)));
    };
    if tool.one_per_batch && !called_once.insert(tool.name) {
        let name = tool.name;
        return Err(Problem::Unusable(format!(
            "Error: a response can hold only one `{name}` call, and this is another one. The call \
             was not run. Send a single `{name}` call that covers all of it."
        )));
    }
    let arguments = arguments_object(&call.arguments).map_err(Problem::Unusable)?;
    let action = (tool.parse)(&arguments)
        .map_err(|problem| Problem::Unusable(unusable_arguments(&problem)))?;
    if let Action::RunShellCommand(run) = &action
        && let Some(refusal) = command_guard::refusal(&run.command, shell, splitter)
    {
        return Err(Problem::Refused(refusal));
    }
    Ok(action)
}

/// What the model reads for a call of `name`, which is none of the `offered` tools.
fn unknown_tool(name: &str, offered: &[&str]) -> String {
    format!(
        "Error: there is no tool named `{name}`. The call was not run. The tools you can call are: \
         {}.",
        offered.join(", ")
    )
}

/// What the model reads for a call whose arguments are wrong, as `problem` says.
fn unusable_arguments(problem: &str) -> String {
    format!("Error: {problem}. The call was not run. Fix the arguments and send it again.")
}

fn arguments_object(arguments: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str(arguments) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err(
            "Error: the arguments must be a JSON object. The call was not run. Send it again."
                .to_owned(),
        ),
        Err(error) => Err(format!(
            "Error: the arguments are not valid JSON ({error}). The call was not run. Send it \
             again with valid JSON arguments."
        )),
    }
}

/// Refuses any argument outside `members`, the arguments a tool takes.
fn only_arguments(arguments: &Map<String, Value>, members: &[&str]) -> Result<(), String> {
    let Some(unknown) = arguments
        .keys()
        .find(|key| !members.contains(&key.as_str()))
    else {
        return Ok(());
    };
    let quoted: Vec<String> = members.iter().map(|member| format!("`{member}`")).collect();
    let takes = match quoted.split_last() {
        Some((only, [])) => format!("only {only}"),
        Some((last, rest)) => format!("only {} and {last}", rest.join(", ")),
        None => "no arguments".to_owned(),
    };
    Err(format!(
        "`{unknown}` is not an argument of this tool, which takes {takes}"
    ))
}

/// The argument `name`: an array of one or more non-empty strings.
fn non_empty_strings(arguments: &Map<String, Value>, name: &str) -> Result<Vec<String>, String> {
    let items = match arguments.get(name) {
        Some(Value::Array(items)) if !items.is_empty() => items,
        Some(_) => {
            return Err(format!(
                "`{name}` must be an array of strings with at least one item"
            ));
        }
        None => return Err(format!("`{name}` is missing")),
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            Value::String(text) if !text.is_empty() => Ok(text.clone()),
            _ => Err(format!("`{name}[{index}]` must be a non-empty string")),
        })
        .collect()
}

/// `value`, the argument or member that `name` refers to, as a string that is not blank.
fn non_blank(value: Option<&Value>, name: &str) -> Result<String, String> {
    match value {
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.clone()),
        Some(_) => Err(format!("`{name}` must be a non-empty string")),
        None => Err(format!("`{name}` is missing")),
    }
}

/// The argument `name`, or an empty string when it is left out.
fn optional_string(arguments: &Map<String, Value>, name: &str) -> Result<String, String> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(format!("`{name}` must be a string")),
    }
}

/// The path in the argument `name`, or `working_directory`, what the client reads there as the
/// session's working directory, when it is left out or blank.
fn path_or_working_directory(
    arguments: &Map<String, Value>,
    name: &str,
    working_directory: &str,
) -> Result<String, String> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(working_directory.to_owned()),
        Some(Value::String(path)) if path.trim().is_empty() => Ok(working_directory.to_owned()),
        // Until the session reports a working directory, the client puts a relative path on the
        // search command line as it is, where a leading `-` reads as an option. With `./` in front
        // the path means the same with or without one.
        Some(Value::String(path)) if path.starts_with('-') => Ok(format!("./{path}")),
        Some(Value::String(path)) => Ok(path.clone()),
        Some(_) => Err(format!("`{name}` must be a string")),
    }
}

/// The most bytes of a message from the client that a result quotes.
const MAX_MESSAGE_BYTES: usize = 2_000;

/// `message` cut at [`MAX_MESSAGE_BYTES`], with a note saying how much was left out.
fn quoted(message: &str) -> String {
    if message.len() <= MAX_MESSAGE_BYTES {
        return message.to_owned();
    }
    let cut = message.floor_char_boundary(MAX_MESSAGE_BYTES);
    format!(
        "{}\n[{} not shown]",
        &message[..cut],
        more(message.len() - cut, "byte")
    )
}

/// Such as "1 more file" or "3 more files".
fn more(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} more {noun}{plural}")
}

/// As many of `lines` as fit in `max_lines` lines and `max_bytes` bytes, joined by newlines, then,
/// when some are left out, the paragraph that `cut_note` writes for their count.
fn capped_lines(
    lines: &[String],
    max_lines: usize,
    max_bytes: usize,
    cut_note: impl FnOnce(usize) -> String,
) -> String {
    let mut text = String::new();
    for (shown, line) in lines.iter().enumerate() {
        let separator = usize::from(!text.is_empty());
        if shown == max_lines || text.len() + separator + line.len() > max_bytes {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&cut_note(lines.len() - shown));
            return text;
        }
        if separator == 1 {
            text.push('\n');
        }
        text.push_str(line);
    }
    text
}

/// The text the model reads for the result of `call`.
pub(crate) fn result_text(call: &ModelCall, outcome: Option<&Outcome>) -> String {
    let tool = TOOLS.iter().find(|tool| tool.name == call.name);
    let arguments = || serde_json::from_str(&call.arguments).unwrap_or_default();
    match outcome {
        None | Some(Outcome::Cancel(())) => match tool {
            Some(tool) => (tool.no_result)(&arguments()),
            None => CANCELLED.to_owned(),
        },
        Some(Outcome::DeniedByHook(denied)) => format!(
            "A hook denied the call before it ran. The reason it gave: {}",
            denied.reason
        ),
        Some(outcome) => tool
            .and_then(|tool| (tool.render)(outcome, &arguments()))
            .unwrap_or_else(|| {
                log::debug!("A `{}` call has a result of another tool", call.name);
                "The call returned a result that cannot be shown.".to_owned()
            }),
    }
}

/// The images the model is shown with the result of `call`, each with the path of its file.
pub(crate) fn result_images(call: &ModelCall, outcome: Option<&Outcome>) -> Vec<(String, Image)> {
    match outcome {
        Some(outcome) if call.name == read_files::TOOL.name => read_files::images(outcome),
        Some(_) | None => Vec::new(),
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
