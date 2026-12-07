//! `read_files`: reads whole files or line ranges through the client's `ReadFiles` action.

use std::path::Path;

use api::any_file_content::Content;
use api::message::tool_call::Tool as Action;
use api::message::tool_call::read_files::File;
use api::message::tool_call_result::Result as Outcome;
use api::read_files_result::{FailedRead, Result as Read};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::Tool;

pub(super) const TOOL: Tool = Tool {
    name: "read_files",
    declared_as: api::ToolType::ReadFiles,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
};

const DESCRIPTION: &str = "Reads files from the local filesystem and returns their contents.

Usage:
- Paths must be absolute.
- Prefer reading a whole file. Pass line ranges only when you have reason to believe what you need \
is in those lines, for example in a very long file.
- When you need several nearby parts of one file, ask for one range that covers them: 50-65 rather \
than 50-55 and 60-65.
- Each returned line is prefixed with its line number and a bar, like `12|`.
- A result may be cut short. It then says how far it got, and you can read the rest with a line \
range.
- If the user gives you a path, assume it is valid. Reading a file that does not exist is fine: you \
get an error back.
- Only files can be read, not directories.
- Images and other binary files are not shown: the result gives their type and size.
- You can read several files in one call. Reading the files that are likely to be useful in one \
batch is better than one call per file.";

/// The longest text one result gives the model. A longer one is cut at a line boundary and says
/// where it stopped.
pub(super) const MAX_RESULT_BYTES: usize = 50_000;

/// The protocol's end of a range that runs to the end of the file.
const TO_THE_END: u32 = u32::MAX;

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "files": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute path to the file."
                        },
                        "ranges": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional line ranges, each written \"start-end\", \
                                            1-based and inclusive, not overlapping. Leave out to \
                                            read the whole file."
                        }
                    },
                    "required": ["path"]
                }
            }
        },
        "required": ["files"]
    })
}

fn parse(arguments: &Map<String, Value>) -> Result<Action, String> {
    let files = match arguments.get("files") {
        Some(Value::Array(files)) if !files.is_empty() => files,
        Some(_) => return Err("`files` must be an array with at least one item".to_owned()),
        None => return Err("`files` is missing".to_owned()),
    };
    let files = files
        .iter()
        .enumerate()
        .map(|(index, file)| file_to_read(index, file))
        .collect::<Result<_, _>>()?;
    Ok(Action::ReadFiles(api::message::tool_call::ReadFiles {
        files,
    }))
}

fn file_to_read(index: usize, file: &Value) -> Result<File, String> {
    // A bare path string is accepted for an item that names no ranges.
    let (path, ranges) = match file {
        Value::String(path) => (Some(path.as_str()), None),
        Value::Object(file) => (file.get("path").and_then(Value::as_str), file.get("ranges")),
        _ => return Err(format!("`files[{index}]` must be an object with a `path`")),
    };
    let path = path
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| format!("`files[{index}].path` must be a non-empty string"))?;
    let ranges = match ranges {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ranges)) => ranges
            .iter()
            .map(|range| lines(index, range))
            .collect::<Result<_, _>>()?,
        Some(_) => {
            return Err(format!(
                "`files[{index}].ranges` must be an array of strings like \"10-20\""
            ));
        }
    };
    Ok(File {
        name: path.to_owned(),
        line_ranges: line_ranges(ranges),
    })
}

/// Lines `first` to `last`, both included; no `last` runs to the end of the file.
#[derive(Clone, Copy)]
struct Lines {
    first: u32,
    last: Option<u32>,
}

/// Reads "start-end", a single line number, or "start-" for the rest of the file.
fn lines(index: usize, range: &Value) -> Result<Lines, String> {
    let invalid = || {
        format!("`files[{index}].ranges` holds {range}, which is not a line range like \"10-20\"")
    };
    let text = range.as_str().ok_or_else(invalid)?.trim();
    let (first, last) = match text.split_once('-') {
        Some((first, last)) => (first.trim(), Some(last.trim())),
        None => (text, None),
    };
    let first: u32 = first.parse().map_err(|_| invalid())?;
    let last = match last {
        None => Some(first),
        Some("") => None,
        Some(last) => Some(last.parse().map_err(|_| invalid())?),
    };
    if first == 0 {
        return Err(format!(
            "`files[{index}].ranges` holds {range}, but line numbers start at 1"
        ));
    }
    if last.is_some_and(|last| last < first) {
        return Err(format!(
            "`files[{index}].ranges` holds {range}, which ends before it starts"
        ));
    }
    Ok(Lines { first, last })
}

/// The protocol's ranges, which are 1-based with an exclusive end. Overlapping ranges are merged:
/// the client would show the overlap once, under the wrong line numbers.
fn line_ranges(mut ranges: Vec<Lines>) -> Vec<api::FileContentLineRange> {
    ranges.sort_by_key(|range| range.first);
    let mut merged: Vec<Lines> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(previous) if previous.last.is_none_or(|last| range.first <= last) => {
                previous.last = previous.last.zip(range.last).map(|(a, b)| a.max(b));
            }
            _ => merged.push(range),
        }
    }
    merged
        .into_iter()
        .map(|range| api::FileContentLineRange {
            start: range.first,
            end: range.last.map_or(TO_THE_END, |last| last.saturating_add(1)),
        })
        .collect()
}

fn render(outcome: &Outcome) -> Option<String> {
    let Outcome::ReadFiles(result) = outcome else {
        return None;
    };
    Some(match &result.result {
        Some(Read::TextFilesSuccess(success)) => render_files(
            success.files.iter().map(Segment::Text),
            &success.failed_reads,
        ),
        Some(Read::AnyFilesSuccess(success)) => render_files(
            success.files.iter().filter_map(|file| match &file.content {
                Some(Content::TextContent(text)) => Some(Segment::Text(text)),
                Some(Content::BinaryContent(binary)) => Some(Segment::Binary(binary)),
                None => None,
            }),
            &success.failed_reads,
        ),
        Some(Read::Error(error)) => format!("Error: {}", error.message),
        None => "Error: the read returned no result.".to_owned(),
    })
}

enum Segment<'a> {
    Text(&'a api::FileContent),
    Binary(&'a api::BinaryFileContent),
}

/// One line of the result and where it comes from.
struct Line<'a> {
    text: String,
    path: &'a str,
    /// The file's line number, for a line of its contents.
    number: Option<u32>,
}

impl<'a> Line<'a> {
    fn other(path: &'a str, text: String) -> Self {
        Self {
            text,
            path,
            number: None,
        }
    }
}

fn render_files<'a>(
    segments: impl Iterator<Item = Segment<'a>>,
    failed: &'a [FailedRead],
) -> String {
    let mut lines = Vec::new();
    for segment in segments {
        match segment {
            Segment::Text(file) => {
                let path = file.file_path.as_str();
                push_header(&mut lines, path);
                let first = file
                    .line_range
                    .as_ref()
                    .map_or(1, |range| range.start.max(1));
                let start = lines.len();
                lines.extend(
                    (first..)
                        .zip(file.content.lines())
                        .map(|(number, line)| Line {
                            text: format!("{number}|{line}"),
                            path,
                            number: Some(number),
                        }),
                );
                if lines.len() == start {
                    let empty = match file.line_range {
                        Some(_) => "There are no lines in the requested range.",
                        None => "The file is empty.",
                    };
                    lines.push(Line::other(path, empty.to_owned()));
                }
            }
            Segment::Binary(file) => {
                let path = file.file_path.as_str();
                push_header(&mut lines, path);
                lines.push(Line::other(
                    path,
                    format!(
                        "{}, {} bytes. The contents are not shown.",
                        binary_kind(path, &file.data),
                        file.data.len()
                    ),
                ));
            }
        }
    }
    for failed in failed {
        push_header(&mut lines, &failed.path);
        lines.push(Line::other(
            &failed.path,
            format!("Error: {}", failed.message),
        ));
    }
    capped(&lines)
}

/// A blank line between files, then the line that names the file.
fn push_header<'a>(lines: &mut Vec<Line<'a>>, path: &'a str) {
    if !lines.is_empty() {
        lines.push(Line::other(path, String::new()));
    }
    lines.push(Line::other(path, format!("File: {path}")));
}

/// The lines joined, up to [`MAX_RESULT_BYTES`], then a note on where they stopped.
fn capped(lines: &[Line]) -> String {
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        let separator = usize::from(!text.is_empty());
        if text.len() + separator + line.text.len() > MAX_RESULT_BYTES {
            text.push_str("\n\n");
            text.push_str(&cut_note(&lines[..index], &lines[index..]));
            return text;
        }
        if separator == 1 {
            text.push('\n');
        }
        text.push_str(&line.text);
    }
    text
}

fn cut_note(shown: &[Line], rest: &[Line]) -> String {
    let path = rest[0].path;
    let stopped_after = shown
        .last()
        .filter(|line| line.path == path)
        .and_then(|line| line.number);
    let mut note = match stopped_after {
        Some(number) => format!(
            "[Cut short at {MAX_RESULT_BYTES} bytes: {path} stopped after line {number}. Read the \
             rest with a line range that starts at line {}.",
            number.saturating_add(1)
        ),
        None => format!("[Cut short at {MAX_RESULT_BYTES} bytes, before {path}."),
    };
    let mut not_shown: Vec<&str> = Vec::new();
    for line in rest.iter().skip_while(|line| line.path == path) {
        if !not_shown.contains(&line.path) {
            not_shown.push(line.path);
        }
    }
    if !not_shown.is_empty() {
        note.push_str(&format!(" Not shown: {}.", not_shown.join(", ")));
    }
    note.push(']');
    note
}

/// The kind of binary data, told by its first bytes, else by the file's extension.
fn binary_kind(path: &str, data: &[u8]) -> String {
    let kind = match data {
        [0x89, b'P', b'N', b'G', ..] => "PNG image",
        [0xFF, 0xD8, 0xFF, ..] => "JPEG image",
        [b'G', b'I', b'F', b'8', ..] => "GIF image",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "WebP image",
        [b'%', b'P', b'D', b'F', ..] => "PDF document",
        _ => {
            return match Path::new(path).extension().and_then(|ext| ext.to_str()) {
                Some(extension) => format!("Binary file (.{extension})"),
                None => "Binary file".to_owned(),
            };
        }
    };
    kind.to_owned()
}

#[cfg(test)]
#[path = "read_files_tests.rs"]
mod tests;
