//! `create_file`: writes a new file through the client's `ApplyFileDiffs` action.

use api::message::tool_call::apply_file_diffs::NewFile;
use api::message::tool_call::{ApplyFileDiffs, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{Tool, edit_results, non_blank, only_arguments, optional_string};

pub(super) const TOOL: Tool = Tool {
    name: "create_file",
    declared_as: api::ToolType::ApplyFileDiffs,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result: edit_results::no_result,
};

const DESCRIPTION: &str = "Creates a file with the given contents.

Usage:
- The path must be absolute. Missing parent directories are created.
- The call fails when the file already exists, unless `allow_overwrite` is true: then the whole \
file is replaced. To change part of an existing file, use `edit_files` instead.
- `contents` must not be empty. To create an empty file, run a command such as `touch`.
- The user reviews the file before it is saved, and may edit it or reject it. The result shows the \
file as it was saved.";

const ARGUMENTS: [&str; 4] = ["file_path", "contents", "summary", "allow_overwrite"];

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "file_path": {
                "type": "string",
                "description": "Absolute path of the file to create."
            },
            "contents": {
                "type": "string",
                "description": "The whole contents of the file."
            },
            "summary": {
                "type": "string",
                "description": "A few words on what the file is for, shown to the user."
            },
            "allow_overwrite": {
                "type": "boolean",
                "description": "True to replace the file if it already exists. Defaults to false."
            }
        },
        "required": ["file_path", "contents"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let file_path = non_blank(arguments.get("file_path"), "file_path")?;
    let content = match arguments.get("contents") {
        // The client skips a new file without contents, without a word.
        Some(Value::String(contents)) if contents.is_empty() => {
            return Err(
                "`contents` is empty, and this tool cannot create an empty file. Create it with a \
                 command such as `touch` instead"
                    .to_owned(),
            );
        }
        Some(Value::String(contents)) => contents.clone(),
        Some(_) => return Err("`contents` must be a string".to_owned()),
        None => return Err("`contents` is missing".to_owned()),
    };
    let summary = optional_string(arguments, "summary")?;
    let allow_overwrite = match arguments.get("allow_overwrite") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(allow_overwrite)) => *allow_overwrite,
        Some(_) => return Err("`allow_overwrite` must be true or false".to_owned()),
    };
    Ok(Action::ApplyFileDiffs(ApplyFileDiffs {
        summary,
        new_files: vec![NewFile {
            file_path,
            content,
            allow_overwrite,
        }],
        ..Default::default()
    }))
}

fn render(outcome: &Outcome, _: &Map<String, Value>) -> Option<String> {
    let Outcome::ApplyFileDiffs(result) = outcome else {
        return None;
    };
    Some(edit_results::text(result, "The file was written."))
}

#[cfg(test)]
#[path = "create_file_tests.rs"]
mod tests;
