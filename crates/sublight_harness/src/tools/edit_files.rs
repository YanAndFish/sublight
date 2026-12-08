//! `edit_files`: replaces text in existing files through the client's `ApplyFileDiffs` action.

use std::sync::LazyLock;

use api::message::tool_call::apply_file_diffs::FileDiff;
use api::message::tool_call::{ApplyFileDiffs, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use regex::Regex;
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
        replace: sent_replace(replace),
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
/// text, with the same pattern.
fn replace_prefix(line: &str) -> Option<&str> {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d+\|").expect("the pattern is valid"));
    PREFIX.find(line).map(|prefix| prefix.as_str())
}

/// The replace text, written so that the client writes exactly its lines. The client joins the
/// lines of a replace text without the newline that ends the last one, and the review adds a newline
/// only to a text that does not end with one, which loses a blank last line: a lone `\n` would
/// delete the line it replaces. One more newline keeps it.
fn sent_replace(replace: &str) -> String {
    match replace.lines().last() {
        Some("") => format!("{replace}\n"),
        Some(_) | None => replace.to_owned(),
    }
}

/// The digits and the rest of a line that starts with ASCII digits and a bar. The client reads
/// such digits as a line number when they fit in a `usize`; it does not parse other digits.
fn number_prefix(line: &str) -> Option<(&str, &str)> {
    let (digits, rest) = line.split_once('|')?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some((digits, rest))
}

/// The line number and the rest of a line that starts with one, as `read_files` writes them: from
/// 1 up.
fn copied_line_number(line: &str) -> Option<(u32, &str)> {
    let (digits, rest) = number_prefix(line)?;
    let number = digits.parse().ok().filter(|number| *number >= 1)?;
    Some((number, rest))
}

/// The search text, written so that the client matches exactly its lines. The client reads a line
/// range from numbers on the first and the last line; when both have one, it strips a number from
/// every line that has one, then joins the lines and splits them again, which loses a blank last
/// line. So a numbered text has a number on every line and repeats a blank last line under the same
/// number. Line numbers the model copied onto every line are replaced, counted from the first one,
/// or from `start` when given. Without either, a text whose first and last lines start with digits
/// and a bar gets `0|` on every line, which the client strips while it drops a range that starts at
/// 0. An empty search stays empty: it inserts at the start of the file.
fn numbered_search(search: &str, start: Option<u32>) -> String {
    if search.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = search.lines().collect();
    let copied: Option<Vec<(u32, &str)>> =
        lines.iter().map(|line| copied_line_number(line)).collect();
    let (lines, first_copied): (Vec<&str>, _) = match copied {
        Some(copied) => (
            copied.iter().map(|(_, line)| *line).collect(),
            copied.first().map(|(number, _)| *number),
        ),
        None => (lines, None),
    };
    let numbered: Vec<String> = match start.or(first_copied) {
        Some(first) => {
            let mut numbered: Vec<String> = (u64::from(first)..)
                .zip(&lines)
                .map(|(number, line)| format!("{number}|{line}"))
                .collect();
            if lines.last() == Some(&"")
                && let Some(blank) = numbered.last().cloned()
            {
                numbered.push(blank);
            }
            numbered
        }
        None if [lines.first(), lines.last()]
            .into_iter()
            .all(|line| line.is_some_and(|line| number_prefix(line).is_some())) =>
        {
            lines.iter().map(|line| format!("0|{line}")).collect()
        }
        None => return search.to_owned(),
    };
    numbered.join("\n")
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
