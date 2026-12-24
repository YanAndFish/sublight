//! `hand_over_to_user`: gives the running command to the user through the client's
//! `TransferShellCommandControlToUser` action, which acts on the command its subtask watches.

use api::message::tool_call::{Tool as Action, TransferShellCommandControlToUser};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{CliTool, Step};
use crate::tools::{non_blank, only_arguments};

pub(super) const TOOL: CliTool = CliTool {
    name: "hand_over_to_user",
    declared_as: Some(api::ToolType::TransferShellCommandControlToUser),
    description: "Gives the running command to the user, who sees `reason`. Use it for a \
password, a passphrase, a token or a code, and for any input that only the user can or should \
give. The call returns once the user gives control back, with the command's output then, or once \
the command ends.",
    parameters,
    parse,
};

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "reason": {
                "type": "string",
                "description": "One sentence to the user that says what they need to do in the \
                                command."
            }
        },
        "required": ["reason"]
    })
}

fn parse(arguments: &Map<String, Value>, _: &str) -> Result<Step, String> {
    only_arguments(arguments, &["reason"])?;
    Ok(Step::Act(Box::new(
        Action::TransferShellCommandControlToUser(TransferShellCommandControlToUser {
            reason: non_blank(arguments.get("reason"), "reason")?,
        }),
    )))
}
