//! The tools the model can call. Each tool lives in a file of its own and is listed in [`TOOLS`];
//! a request offers the ones the client declared in it.

mod read_files;

use std::collections::HashSet;

use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value};
use warp_multi_agent_api as api;

use crate::IdSource;
use crate::chat_completions::client::StreamedCall;
use crate::chat_completions::wire::{FinishReason, ToolDefinition};
use crate::server_data::ModelCall;

/// What the model reads for a call that has no result: the client sends none for a call the user
/// cancelled or rejected.
pub(crate) const CANCELLED: &str = "The call was cancelled and did not run.";

const NOT_RUN_WITH_THE_BATCH: &str =
    "Not run: another call in this batch was invalid. Send this call again.";

const CUT_OFF: &str = "Error: your response reached its output token limit, so this call may be \
                       cut off. It was not run. Send it again.";

pub(crate) struct Tool {
    /// The name the model calls the tool by.
    pub(crate) name: &'static str,
    /// The tool the client declares for this one to be offered.
    pub(crate) declared_as: api::ToolType,
    pub(crate) description: &'static str,
    /// The JSON schema of the arguments.
    pub(crate) parameters: fn() -> Value,
    /// The protocol action for the arguments, or what is wrong with them.
    pub(crate) parse: fn(&Map<String, Value>) -> Result<Action, String>,
    /// The text the model reads for the result of a call with these arguments, or `None` for a
    /// result of another tool. The arguments are empty when the stored ones are no JSON object.
    pub(crate) render: fn(&Outcome, &Map<String, Value>) -> Option<String>,
}

const TOOLS: &[Tool] = &[read_files::TOOL];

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

/// The streamed calls, each with an id no other call in the batch has. Empty arguments become
/// `{}`: some servers send them for a call without any, and strict ones refuse them in a later
/// request.
pub(crate) fn model_calls(streamed: Vec<StreamedCall>, ids: &dyn IdSource) -> Vec<ModelCall> {
    let mut seen = HashSet::new();
    streamed
        .into_iter()
        .map(|call| {
            let id = if call.id.is_empty() || seen.contains(&call.id) {
                ids.new_id()
            } else {
                call.id
            };
            seen.insert(id.clone());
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

/// The actions for `calls`, in order, when every call can run; otherwise, for each call, the text
/// the model reads instead of a result.
pub(crate) fn check(
    offered: &[&Tool],
    calls: &[ModelCall],
    finish_reason: Option<FinishReason>,
) -> Result<Vec<Action>, Vec<String>> {
    let checked: Vec<_> = calls
        .iter()
        .map(|call| check_one(offered, call, finish_reason))
        .collect();
    if checked.iter().all(Result::is_ok) {
        return Ok(checked.into_iter().flatten().collect());
    }
    Err(checked
        .into_iter()
        .map(|checked| checked.map_or_else(|error| error, |_| NOT_RUN_WITH_THE_BATCH.to_owned()))
        .collect())
}

fn check_one(
    offered: &[&Tool],
    call: &ModelCall,
    finish_reason: Option<FinishReason>,
) -> Result<Action, String> {
    if finish_reason == Some(FinishReason::Length) {
        return Err(CUT_OFF.to_owned());
    }
    let Some(tool) = offered.iter().find(|tool| tool.name == call.name) else {
        let names: Vec<_> = offered.iter().map(|tool| tool.name).collect();
        return Err(format!(
            "Error: there is no tool named `{}`. The call was not run. The tools you can call \
             are: {}.",
            call.name,
            names.join(", ")
        ));
    };
    let arguments = arguments_object(&call.arguments)?;
    (tool.parse)(&arguments).map_err(|problem| {
        format!("Error: {problem}. The call was not run. Fix the arguments and send it again.")
    })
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

/// The text the model reads for the result of `call`.
pub(crate) fn result_text(call: &ModelCall, outcome: Option<&Outcome>) -> String {
    match outcome {
        None | Some(Outcome::Cancel(())) => CANCELLED.to_owned(),
        Some(Outcome::DeniedByHook(denied)) => format!(
            "A hook denied the call before it ran. The reason it gave: {}",
            denied.reason
        ),
        Some(outcome) => {
            let arguments = serde_json::from_str(&call.arguments).unwrap_or_default();
            TOOLS
                .iter()
                .find(|tool| tool.name == call.name)
                .and_then(|tool| (tool.render)(outcome, &arguments))
                .unwrap_or_else(|| {
                    log::debug!("A `{}` call has a result of another tool", call.name);
                    "The call returned a result that cannot be shown.".to_owned()
                })
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
