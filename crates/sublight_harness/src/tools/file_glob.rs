//! `file_glob`: finds files by name through the client's `FileGlobV2` action.

use api::file_glob_v2_result::{Result as Found, Success};
use api::message::tool_call::{FileGlobV2, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{
    Tool, capped_lines, non_empty_strings, not_run, only_arguments, path_or_working_directory,
    quoted,
};

pub(super) const TOOL: Tool = Tool {
    name: "file_glob",
    declared_as: api::ToolType::FileGlobV2,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result: not_run,
};

const DESCRIPTION: &str = "Finds files by name below a directory and returns their absolute paths.

Usage:
- `patterns` holds one or more file name patterns using `*`, `?` and `[...]`, such as `*.rs` or \
`Cargo.toml`. A file is listed when its name matches any of them.
- Patterns match file names at any depth below `search_dir`, so `*.rs` finds every Rust file in the \
tree. A pattern cannot contain `/`: put the directory in `search_dir` instead.
- `search_dir` is the absolute path of the directory to search. Leave it out to search the current \
working directory.
- Inside a git repository, files that git ignores are not listed, and a pattern can also match a \
directory name on the way to a file: `test*` lists the files under `tests/` as well.
- A search that takes longer than 10 seconds fails. Search a smaller directory then.";

/// The most paths one result lists.
pub(super) const MAX_PATHS: usize = 500;

/// The most bytes of paths one result lists.
const MAX_RESULT_BYTES: usize = 50_000;

const ARGUMENTS: [&str; 2] = ["patterns", "search_dir"];

/// What the client reads as a `search_dir` left out: it searches the session's working directory
/// and shows "the current directory". A `.` would search the same but show as a path.
const WORKING_DIRECTORY: &str = "";

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "patterns": {
                "type": "array",
                "minItems": 1,
                "items": { "type": "string" },
                "description": "File name patterns, such as \"*.rs\". No `/`."
            },
            "search_dir": {
                "type": "string",
                "description": "Absolute path of the directory to search. Leave out to search the \
                                current working directory."
            }
        },
        "required": ["patterns"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    glob(arguments).map(Action::FileGlobV2)
}

fn glob(arguments: &Map<String, Value>) -> Result<FileGlobV2, String> {
    only_arguments(arguments, &ARGUMENTS)?;
    let patterns = non_empty_strings(arguments, "patterns")?;
    // Outside a git repository the client matches patterns with `find -name`, which compares the
    // file name alone, so a pattern with a directory in it would silently match nothing.
    if let Some((index, pattern)) = patterns
        .iter()
        .enumerate()
        .find(|(_, pattern)| pattern.contains('/'))
    {
        return Err(format!(
            "`patterns[{index}]` is {pattern:?}, which contains `/`. Patterns match file names \
             only: put the directory in `search_dir` and keep the file name part, such as \
             \"*.rs\". Patterns match at any depth, so `**/` is never needed"
        ));
    }
    // The client joins each pattern to the search directory as written, and `git ls-files` reads
    // `DIR/..` as the parent directory. A backslash separates directories in Windows paths.
    if let Some((index, pattern)) = patterns
        .iter()
        .enumerate()
        .find(|(_, pattern)| pattern.split('\\').any(|part| part == ".."))
    {
        return Err(format!(
            "`patterns[{index}]` is {pattern:?}, which names the parent directory. Patterns match \
             file names below `search_dir` only: to search a parent directory, put its absolute \
             path in `search_dir`"
        ));
    }
    // A file name with a newline never comes back whole: the client splits `find`'s output into
    // lines, and `git ls-files` lists such a name quoted, with the newline escaped.
    if let Some(index) = patterns.iter().position(|pattern| pattern.contains('\n')) {
        return Err(format!(
            "`patterns[{index}]` contains a line break, which no file name the search reports can \
             hold. Give several patterns as separate elements of `patterns`"
        ));
    }
    Ok(FileGlobV2 {
        patterns,
        search_dir: path_or_working_directory(arguments, "search_dir", WORKING_DIRECTORY)?,
        ..Default::default()
    })
}

fn render(outcome: &Outcome, arguments: &Map<String, Value>) -> Option<String> {
    let Outcome::FileGlobV2(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Found::Success(success)) => found(success, may_list_directories(arguments)),
        Some(Found::Error(error)) => format!(
            "Error: {}\n\nThe search fails as a whole when it takes longer than 10 seconds or, \
             outside a git repository, when it meets a directory it cannot read. Try a smaller \
             directory.",
            quoted(error.message.trim_end())
        ),
        None => "Error: the search returned no result.".to_owned(),
    })
}

/// Outside a git repository the client runs `find DIR -type f -name A -o -name B`, where `-type f`
/// binds to the first pattern only. A call whose stored arguments no longer parse may have had
/// several patterns.
fn may_list_directories(arguments: &Map<String, Value>) -> bool {
    glob(arguments).map_or(true, |glob| glob.patterns.len() > 1)
}

/// The text of a search that ran. The paths are sorted, so the same result always reads the same:
/// outside a git repository the client lists them in the order `find` meets them.
fn found(success: &Success, may_list_directories: bool) -> String {
    let mut text = if success.matched_files.is_empty() {
        "No files match.".to_owned()
    } else {
        let mut paths: Vec<String> = success
            .matched_files
            .iter()
            .map(|matched| matched.file_path.clone())
            .collect();
        paths.sort_unstable();
        paths.dedup();
        let mut text = capped_lines(&paths, MAX_PATHS, MAX_RESULT_BYTES, |left_out| {
            format!(
                "[Cut short: {left_out} more not shown. Use narrower patterns or a smaller \
                 directory.]"
            )
        });
        if may_list_directories {
            text.push_str(
                "\n\nOutside a git repository this list may also hold directories whose names \
                 match the second or a later pattern.",
            );
        }
        text
    };
    let warnings = success.warnings.trim();
    if !warnings.is_empty() {
        text.push_str(&format!("\n\nWarnings: {}", quoted(warnings)));
    }
    text
}

#[cfg(test)]
#[path = "file_glob_tests.rs"]
mod tests;
