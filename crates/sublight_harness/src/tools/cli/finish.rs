//! `finish`: the subagent stops looking after the command, which runs on. The harness carries it
//! out itself; the client never sees the call.

use serde_json::{Map, Value, json};

use super::{CliTool, Step};
use crate::tools::{non_blank, only_arguments};

pub(super) const TOOL: CliTool = CliTool {
    name: "finish",
    declared_as: None,
    description: "Stops looking after the command while it keeps running in the user's \
terminal, and reports `summary` to the main agent. Use it when the task is done and the command \
is meant to keep running, or when what is left is not yours to do. A command that is meant to \
end needs no `finish`: once it ends, its output goes to the main agent on its own.",
    parameters,
    parse,
};

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": {
                "type": "string",
                "description": "For the main agent: what was done, what state the command is \
                                in, and anything the user asked that you left untouched."
            }
        },
        "required": ["summary"]
    })
}

fn parse(arguments: &Map<String, Value>, _: &str) -> Result<Step, String> {
    only_arguments(arguments, &["summary"])?;
    Ok(Step::Finish(non_blank(
        arguments.get("summary"),
        "summary",
    )?))
}
