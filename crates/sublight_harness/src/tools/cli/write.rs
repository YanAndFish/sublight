//! `write_line` and `write_text`: send text to the running command through the client's
//! `WriteToLongRunningShellCommand` action, as typed keys ending in Enter or as a pasted block.

use api::message::tool_call::write_to_long_running_shell_command::{Mode, mode};
use api::message::tool_call::{Tool as Action, WriteToLongRunningShellCommand};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::CliTool;
use crate::tools::only_arguments;

pub(super) const WRITE_LINE: CliTool = CliTool {
    name: "write_line",
    declared_as: api::ToolType::WriteToLongRunningShellCommand,
    description: "Types `text` into the running command and presses Enter. Use it for a \
program that reads whole lines: a shell prompt, a REPL such as `python`, `node` or `psql`, or a \
yes/no question. An empty `text` presses Enter alone. The result shows the command's output a \
moment after the write.",
    parameters: line_parameters,
    parse: parse_line,
};

pub(super) const WRITE_TEXT: CliTool = CliTool {
    name: "write_text",
    declared_as: api::ToolType::WriteToLongRunningShellCommand,
    description: "Pastes `text` into the running command as it is, without pressing Enter. \
Use it for input of several lines, or input whose indentation must survive. The result shows the \
command's output a moment after the write.",
    parameters: text_parameters,
    parse: parse_text,
};

fn line_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "text": {
                "type": "string",
                "description": "The line to type, without a line break. Empty to press Enter \
                                alone."
            }
        },
        "required": ["text"]
    })
}

fn text_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "text": {
                "type": "string",
                "description": "The text to paste, exactly as the program should receive it."
            }
        },
        "required": ["text"]
    })
}

fn parse_line(arguments: &Map<String, Value>, command_id: &str) -> Result<Action, String> {
    only_arguments(arguments, &["text"])?;
    let text = match arguments.get("text") {
        Some(Value::String(text)) => text,
        Some(_) => return Err("`text` must be a string".to_owned()),
        None => return Err("`text` is missing".to_owned()),
    };
    // A break at the end stands for the Enter that follows anyway.
    let line = ["\r\n", "\n", "\r"]
        .iter()
        .find_map(|line_break| text.strip_suffix(line_break))
        .unwrap_or(text);
    if line.contains(['\n', '\r']) {
        return Err(
            "`text` holds a line break, and each one would press Enter. Send one line per call, \
             or use `write_text` for input of several lines"
                .to_owned(),
        );
    }
    // Raw, not the client's line mode: that one types ^A first, which a program reading through
    // the terminal's own line discipline (`read`, a yes/no question) takes as input.
    let mut input = line.as_bytes().to_vec();
    input.push(b'\r');
    Ok(write(input, mode::Mode::Raw(()), command_id))
}

fn parse_text(arguments: &Map<String, Value>, command_id: &str) -> Result<Action, String> {
    only_arguments(arguments, &["text"])?;
    let text = match arguments.get("text") {
        Some(Value::String(text)) if !text.is_empty() => text,
        Some(_) => return Err("`text` must be a non-empty string".to_owned()),
        None => return Err("`text` is missing".to_owned()),
    };
    Ok(write(
        text.as_bytes().to_vec(),
        mode::Mode::Block(()),
        command_id,
    ))
}

/// The write of `input` into the command `command_id` in `mode`.
pub(super) fn write(input: Vec<u8>, mode: mode::Mode, command_id: &str) -> Action {
    Action::WriteToLongRunningShellCommand(WriteToLongRunningShellCommand {
        input,
        mode: Some(Mode { mode: Some(mode) }),
        command_id: command_id.to_owned(),
    })
}
