//! `edit_files`: replaces text in existing files through the client's `ApplyFileDiffs` action.

use api::message::tool_call::apply_file_diffs::FileDiff;
use api::message::tool_call::{ApplyFileDiffs, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{Tool, edit_results, non_blank, only_arguments, optional_string};

pub(super) const TOOL: Tool = Tool {
    name: "edit_files",
    declared_as: api::ToolType::ApplyFileDiffs,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result: edit_results::no_result,
};

const DESCRIPTION: &str = "Changes existing files by replacing exact text.

Usage:
- Paths must be absolute.
- Read a file with `read_files` before you edit it, and edit what it holds now, not what you \
remember of it.
- Each item of `diffs` replaces `search` with `replace` in the file at `file_path`. `search` must \
match the file exactly, white space and indentation included, and hold enough lines to pick out a \
single place in the file.
- Give `search_start_line_number`: the number of the first line of `search` as `read_files` shows \
it, before the `|`. It helps find the place; the text must still match.
- Never put the line-number prefixes of `read_files` (like `12|`) into `search` or `replace`: copy \
only the text after the bar.
- An empty `search` inserts `replace` at the start of the file.
- Make all the changes a task needs in one call, in one file or in several. If any `search` does \
not match or any file is missing, nothing of the call is applied. A failure counts search blocks \
from 1 among the items for the same file, in the order you sent them.
- The user reviews the change before it is saved, and may edit it or reject it. The result shows \
each changed part as it was saved.
- To create a file, use `create_file`. To delete one, run a command.";

const ARGUMENTS: [&str; 2] = ["title", "diffs"];

const DIFF_MEMBERS: [&str; 4] = ["file_path", "search", "replace", "search_start_line_number"];

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "description": "A few words on what the change does, shown to the user."
            },
            "diffs": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "file_path": {
                            "type": "string",
                            "description": "Absolute path to the file."
                        },
                        "search": {
                            "type": "string",
                            "description": "The exact text to replace, without line-number \
                                            prefixes. Empty to insert at the start of the file."
                        },
                        "replace": {
                            "type": "string",
                            "description": "The text that takes its place."
                        },
                        "search_start_line_number": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "The line number of the first line of `search`, as \
                                            `read_files` shows it."
                        }
                    },
                    "required": ["file_path", "search", "replace"]
                }
            }
        },
        "required": ["diffs"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let summary = optional_string(arguments, "title")?;
    let diffs = match arguments.get("diffs") {
        Some(Value::Array(diffs)) if !diffs.is_empty() => diffs,
        Some(_) => return Err("`diffs` must be an array with at least one item".to_owned()),
        None => return Err("`diffs` is missing".to_owned()),
    };
    let diffs = diffs
        .iter()
        .enumerate()
        .map(|(index, diff)| file_diff(index, diff))
        .collect::<Result<_, _>>()?;
    Ok(Action::ApplyFileDiffs(ApplyFileDiffs {
        summary,
        diffs,
        ..Default::default()
    }))
}

fn file_diff(index: usize, diff: &Value) -> Result<FileDiff, String> {
    let Value::Object(diff) = diff else {
        return Err(format!(
            "`diffs[{index}]` must be an object with `file_path`, `search` and `replace`"
        ));
    };
    if let Some(unknown) = diff
        .keys()
        .find(|key| !DIFF_MEMBERS.contains(&key.as_str()))
    {
        return Err(format!(
            "`diffs[{index}].{unknown}` is not a member of an item, which has only `file_path`, \
             `search`, `replace` and `search_start_line_number`"
        ));
    }
    let file_path = non_blank(diff.get("file_path"), &format!("diffs[{index}].file_path"))?;
    let text = |member: &str| match diff.get(member) {
        Some(Value::String(text)) => Ok(text.as_str()),
        Some(_) => Err(format!("`diffs[{index}].{member}` must be a string")),
        None => Err(format!("`diffs[{index}].{member}` is missing")),
    };
    let search = text("search")?;
    let replace = text("replace")?;
    let start = match diff.get("search_start_line_number") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .filter(|number| *number >= 1)
                .ok_or_else(|| invalid_start(index))?,
        ),
        Some(_) => return Err(invalid_start(index)),
    };
    // The client drops a block whose search and replace are both empty, without a word.
    if search.is_empty() && replace.is_empty() {
        return Err(format!(
            "`diffs[{index}]` has an empty `search` and an empty `replace`, which changes nothing"
        ));
    }
    if let Some((line, prefix)) = replace
        .lines()
        .enumerate()
        .find_map(|(line, text)| replace_prefix(text).map(|prefix| (line + 1, prefix)))
    {
        return Err(format!(
            "line {line} of `diffs[{index}].replace` starts with `{prefix}`, like the line numbers \
             of `read_files`, and the prefix would be removed. If you copied line numbers into \
             `replace`, delete them. If the file is meant to hold that line as it is, write that \
             line another way, for example with a command"
        ));
    }
    Ok(FileDiff {
        file_path,
        search: numbered_search(search, start),
        replace: replace.to_owned(),
    })
}

fn invalid_start(index: usize) -> String {
    format!(
        "`diffs[{index}].search_start_line_number` must be a line number, a whole number from 1 \
         to {}",
        u32::MAX
    )
}

/// The digits and bar that start `line`, which the client strips from every line of a replace
/// text. Its pattern is `^\d+\|`, whose `\d` takes any Unicode digit.
fn replace_prefix(line: &str) -> Option<&str> {
    let digits = line.len() - line.trim_start_matches(char::is_numeric).len();
    (digits > 0 && line[digits..].starts_with('|')).then(|| &line[..=digits])
}

/// The line number and the rest of a line that starts with one, as `read_files` writes them.
fn copied_line_number(line: &str) -> Option<(u32, &str)> {
    let (number, rest) = line.split_once('|')?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((number.parse().ok()?, rest))
}

/// The search text as the client reads it. The client takes a line range from the line numbers
/// that start the first and the last line, and strips them from every line that has one; without
/// both, it matches the text as it is. Line numbers the model copied from a `read_files` result
/// onto every line are replaced, so the numbers count up from the first one, or from `start` when
/// given. An empty search stays empty: it inserts at the start of the file.
fn numbered_search(search: &str, start: Option<u32>) -> String {
    if search.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = search.lines().collect();
    let copied: Option<Vec<(u32, &str)>> =
        lines.iter().map(|line| copied_line_number(line)).collect();
    let (lines, first_copied) = match copied {
        Some(copied) => (
            copied.iter().map(|(_, line)| *line).collect(),
            copied.first().map(|(number, _)| *number),
        ),
        None => (lines, None),
    };
    match start.or(first_copied) {
        Some(first) => (u64::from(first)..)
            .zip(lines)
            .map(|(number, line)| format!("{number}|{line}"))
            .collect::<Vec<_>>()
            .join("\n"),
        None => search.to_owned(),
    }
}

fn render(outcome: &Outcome, _: &Map<String, Value>) -> Option<String> {
    let Outcome::ApplyFileDiffs(result) = outcome else {
        return None;
    };
    Some(edit_results::text(result, "The edit was applied."))
}

#[cfg(test)]
#[path = "edit_files_tests.rs"]
mod tests;
