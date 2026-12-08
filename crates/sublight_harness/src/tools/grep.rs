//! `grep`: finds the lines of files that match patterns, through the client's `Grep` action.

use std::collections::{BTreeMap, BTreeSet};

use api::grep_result::Result as Found;
use api::grep_result::success::GrepFileMatch;
use api::message::tool_call::{Grep, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{
    Tool, capped_lines, more, non_empty_strings, not_run, only_arguments,
    path_or_working_directory, quoted,
};

pub(super) const TOOL: Tool = Tool {
    name: "grep",
    declared_as: api::ToolType::Grep,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result: not_run,
};

const DESCRIPTION: &str = "Searches the contents of files for lines that match regular \
expressions.

Usage:
- `queries` holds one or more patterns. A line matches when it matches any of them.
- `path` is the absolute path of the directory or the file to search. Leave it out to search the \
current working directory.
- The result lists each file that has matches with the numbers of its matching lines, like \
`/repo/src/main.rs: 12, 40`. It never shows the lines themselves: read them with `read_files`, with \
line ranges around those numbers.
- Patterns are extended regular expressions, run by `git grep` inside a git repository and by other \
engines elsewhere. Use only syntax that all of them understand: literal text, `.`, `*`, `+`, `?`, \
`|`, `(...)`, `[...]`, `^`, `$` and `{n,m}`. Do not use `\\d`, `\\w`, `\\s`, `\\b` or lookaround: \
write `[0-9]` for a digit and `[[:space:]]` for white space. Escape a literal `.`, `(` or `[` with a \
backslash.
- Matching is case-sensitive, and binary files are skipped.
- Inside a git repository, files that git ignores are not searched; untracked files are. Outside a \
repository, hidden files and directories may be skipped.
- A search that takes longer than 10 seconds fails. Search a smaller directory then.";

/// The most bytes of file lines one result shows.
pub(super) const MAX_RESULT_BYTES: usize = 20_000;

/// The most line numbers one file lists.
pub(super) const MAX_LINES_PER_FILE: usize = 100;

/// A local search that does not run `git grep` reports neither a path that does not exist nor a
/// pattern its engine rejects: both come back as no matches. A path that does not exist never runs
/// `git grep`, since the client finds no git repository there.
const NO_MATCHES: &str = "No matches. A path that does not exist, or a pattern the search engine \
                          cannot parse, can also end this way: check them if you expected matches.";

const ARGUMENTS: [&str; 2] = ["queries", "path"];

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "queries": {
                "type": "array",
                "minItems": 1,
                "items": { "type": "string" },
                "description": "Extended regular expressions. A line matches when it matches any \
                                of them."
            },
            "path": {
                "type": "string",
                "description": "Absolute path of the directory or file to search. Leave out to \
                                search the current working directory."
            }
        },
        "required": ["queries"]
    })
}

/// What the client reads as the session's working directory in `path`, and shows as "the current
/// directory".
const WORKING_DIRECTORY: &str = ".";

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    Ok(Action::Grep(Grep {
        queries: vec![one_pattern(single_line_queries(arguments)?)],
        path: path_or_working_directory(arguments, "path", WORKING_DIRECTORY)?,
    }))
}

/// The queries, refused when one holds a newline: `git grep` and `grep` split a pattern at each
/// newline into several, and an empty piece matches every line, while the local search outside a
/// git repository keeps the newline in the pattern.
fn single_line_queries(arguments: &Map<String, Value>) -> Result<Vec<String>, String> {
    let queries = non_empty_strings(arguments, "queries")?;
    match queries.iter().position(|query| query.contains('\n')) {
        Some(index) => Err(format!(
            "`queries[{index}]` contains a line break. grep matches one line at a time, so a \
             pattern cannot span lines: give several patterns as separate elements of `queries`"
        )),
        None => Ok(queries),
    }
}

/// One pattern that matches what any of `queries` matches. Outside a git repository the client's
/// local search takes its first argument as the pattern and every other one as a path to search,
/// so only one pattern may go out, and it must not start with a dash.
fn one_pattern(mut queries: Vec<String>) -> String {
    match queries.as_slice() {
        [query] if !query.starts_with('-') => queries.remove(0),
        _ => queries
            .iter()
            .map(|query| format!("({query})"))
            .collect::<Vec<_>>()
            .join("|"),
    }
}

fn render(outcome: &Outcome, _: &Map<String, Value>) -> Option<String> {
    let Outcome::Grep(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Found::Success(success)) => matches(&success.matched_files),
        Some(Found::Error(error)) => format!("Error: {}", quoted(error.message.trim_end())),
        None => "Error: the search returned no result.".to_owned(),
    })
}

/// One line per file, sorted by path, with its line numbers in order, so the same result always
/// reads the same: the client lists the files in no fixed order.
fn matches(files: &[GrepFileMatch]) -> String {
    let mut lines_by_file: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    for file in files {
        lines_by_file
            .entry(&file.file_path)
            .or_default()
            .extend(file.matched_lines.iter().map(|line| line.line_number));
    }
    if lines_by_file.is_empty() {
        return NO_MATCHES.to_owned();
    }
    let lines: Vec<String> = lines_by_file
        .into_iter()
        .map(|(path, numbers)| file_line(path, &numbers))
        .collect();
    capped_lines(&lines, usize::MAX, MAX_RESULT_BYTES, |left_out| {
        format!(
            "[Cut short: {} with matches not shown. Narrow the path or the queries.]",
            more(left_out, "file")
        )
    })
}

fn file_line(path: &str, numbers: &BTreeSet<u32>) -> String {
    if numbers.is_empty() {
        return path.to_owned();
    }
    let listed: Vec<String> = numbers
        .iter()
        .take(MAX_LINES_PER_FILE)
        .map(u32::to_string)
        .collect();
    let mut line = format!("{path}: {}", listed.join(", "));
    if numbers.len() > MAX_LINES_PER_FILE {
        line.push_str(&format!(
            " and {}",
            more(numbers.len() - MAX_LINES_PER_FILE, "line")
        ));
    }
    line
}

#[cfg(test)]
#[path = "grep_tests.rs"]
mod tests;
