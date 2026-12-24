//! `read_output`: reads the running command's output through the client's `ReadShellCommandOutput`
//! action.

use api::message::tool_call::{ReadShellCommandOutput, Tool as Action};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{CliTool, Step};
use crate::tools::{only_arguments, read_command_output};

pub(super) const TOOL: CliTool = CliTool {
    name: "read_output",
    declared_as: Some(api::ToolType::ReadShellCommandOutput),
    description: "Reads the running command's output. Leave out `wait_seconds` to wait until \
the command ends, for up to 120 seconds; if it is still running then, you get its output so far. \
`wait_seconds: 0` returns at once. Any other number waits up to that many seconds, 120 at most, \
and returns as soon as the command ends.",
    parameters,
    parse,
};

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "wait_seconds": {
                "type": "integer",
                "minimum": 0,
                "description": "Leave out to wait until the command ends, up to 120 seconds. 0 \
                                returns at once; any other number waits up to that many seconds \
                                (120 at most), less if the command ends sooner."
            }
        }
    })
}

fn parse(arguments: &Map<String, Value>, command_id: &str) -> Result<Step, String> {
    only_arguments(arguments, &["wait_seconds"])?;
    Ok(Step::Act(Box::new(Action::ReadShellCommandOutput(
        ReadShellCommandOutput {
            command_id: command_id.to_owned(),
            delay: Some(read_command_output::delay(arguments)?),
        },
    ))))
}
