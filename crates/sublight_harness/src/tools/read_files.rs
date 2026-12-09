//! `read_files`: reads whole files or line ranges through the client's `ReadFiles` action.

use std::path::Path;

use api::any_file_content::Content;
use api::message::tool_call::read_files::File;
use api::message::tool_call::{ReadFiles, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::read_files_result::{FailedRead, Result as Read};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{Tool, not_run};
use crate::chat_completions::wire::{Image, ImageKind};

pub(super) const TOOL: Tool = Tool {
    name: "read_files",
    declared_as: api::ToolType::ReadFiles,
    one_per_batch: false,
    description: DESCRIPTION,
    parameters,
    parse,
    render,
    no_result: not_run,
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
- PNG, JPEG, GIF and WebP images are shown, in a message that follows the result. Other binary \
files are not shown: the result gives their type and size.
- You can read several files in one call. Reading the files that are likely to be useful in one \
batch is better than one call per file.";

/// The most bytes of lines one result shows. A longer result is cut at a line boundary and ends
/// with a note on where it stopped.
pub(super) const MAX_RESULT_BYTES: usize = 50_000;

/// The protocol's end of a range that runs to the end of the file.
const TO_THE_END: u32 = u32::MAX;

/// The highest line number a range may name: a protocol range excludes its end, which is a `u32`.
const MAX_LINE: u32 = u32::MAX - 1;

const ITEM_MEMBERS: [&str; 2] = ["path", "ranges"];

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
    if let Some(unknown) = arguments.keys().find(|key| *key != "files") {
        return Err(format!(
            "`{unknown}` is not an argument of this tool, which takes only `files`"
        ));
    }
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
    Ok(Action::ReadFiles(ReadFiles { files }))
}

fn file_to_read(index: usize, file: &Value) -> Result<File, String> {
    let (path, ranges) = match file {
        Value::String(path) => (Some(path.as_str()), None),
        Value::Object(file) => {
            if let Some(unknown) = file
                .keys()
                .find(|key| !ITEM_MEMBERS.contains(&key.as_str()))
            {
                return Err(format!(
                    "`files[{index}].{unknown}` is not a member of an item, which has only \
                     `path` and `ranges`"
                ));
            }
            (file.get("path").and_then(Value::as_str), file.get("ranges"))
        }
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

/// A range of lines the model asked for.
#[derive(Clone, Copy)]
struct Lines {
    first: u32,
    /// The last line, included; `None` runs to the end of the file.
    last: Option<u32>,
}

/// Reads "start-end", a single line number, or "start-" for the rest of the file.
fn lines(index: usize, range: &Value) -> Result<Lines, String> {
    let invalid = || {
        format!("`files[{index}].ranges` holds {range}, which is not a line range like \"10-20\"")
    };
    let line = |text: &str| {
        let number: u64 = text.parse().map_err(|_| invalid())?;
        u32::try_from(number)
            .ok()
            .filter(|number| *number <= MAX_LINE)
            .ok_or_else(|| {
                format!(
                    "`files[{index}].ranges` holds {range}, but line numbers go up to {MAX_LINE}"
                )
            })
    };
    let text = range.as_str().ok_or_else(invalid)?.trim();
    let (first, last) = match text.split_once('-') {
        Some((first, last)) => (first.trim(), Some(last.trim())),
        None => (text, None),
    };
    let first = line(first)?;
    let last = match last {
        None => Some(first),
        Some("") => None,
        Some(last) => Some(line(last)?),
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

fn render(outcome: &Outcome, _: &Map<String, Value>) -> Option<String> {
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

/// One line of the result.
struct Line<'a> {
    text: String,
    /// The file the line is about.
    path: &'a str,
    /// The read the line belongs to, counted across the result. A file read in several ranges has
    /// one read per range.
    part: usize,
    kind: LineKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LineKind {
    /// The line that names the file of a read, or the blank line before it.
    Header,
    /// A line of the file, with its line number.
    Numbered(u32),
    /// What the result says about the file besides its lines.
    Note,
}

/// The lines of a result, read by read.
#[derive(Default)]
pub(super) struct Output<'a> {
    lines: Vec<Line<'a>>,
    parts: usize,
}

impl<'a> Output<'a> {
    /// Starts the lines of the next read, about `path`.
    pub(super) fn start(&mut self, path: &'a str) {
        let part = self.parts;
        self.parts += 1;
        if part > 0 {
            self.lines.push(Line {
                text: String::new(),
                path,
                part,
                kind: LineKind::Header,
            });
        }
        self.lines.push(Line {
            text: header(path),
            path,
            part,
            kind: LineKind::Header,
        });
    }

    pub(super) fn push(&mut self, kind: LineKind, text: String) {
        let last = self.lines.last().expect("a read starts with its header");
        let (path, part) = (last.path, last.part);
        self.lines.push(Line {
            text,
            path,
            part,
            kind,
        });
    }

    pub(super) fn push_numbered<'l>(&mut self, first: u32, lines: impl Iterator<Item = &'l str>) {
        for (number, line) in (first..=u32::MAX).zip(lines) {
            self.push(LineKind::Numbered(number), format!("{number}|{line}"));
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The lines joined, cut short at [`MAX_RESULT_BYTES`].
    pub(super) fn text(&self) -> String {
        capped(&self.lines)
    }
}

fn render_files<'a>(
    segments: impl Iterator<Item = Segment<'a>>,
    failed: &'a [FailedRead],
) -> String {
    let mut output = Output::default();
    for segment in segments {
        match segment {
            Segment::Text(file) => {
                output.start(&file.file_path);
                match &file.line_range {
                    None => whole_file(&mut output, &file.content),
                    Some(range) => file_range(&mut output, range, &file.content),
                }
            }
            Segment::Binary(file) => {
                let path = file.file_path.as_str();
                output.start(path);
                let shown = match image_kind(&file.data) {
                    Some(_) => "The image is shown in the message after the results.",
                    None => "The contents are not shown.",
                };
                output.push(
                    LineKind::Note,
                    format!(
                        "{}, {} bytes. {shown}",
                        binary_kind(path, &file.data),
                        file.data.len()
                    ),
                );
            }
        }
    }
    for failed in failed {
        output.start(&failed.path);
        output.push(LineKind::Note, format!("Error: {}", failed.message));
    }
    output.text()
}

pub(super) fn whole_file(output: &mut Output, content: &str) {
    if content.is_empty() {
        output.push(LineKind::Note, "The file is empty.".to_owned());
    }
    output.push_numbered(1, content.lines());
}

/// The client ends the content of a range, and of a read it cut short, without the newline of its
/// last line, so a blank last line is a line of its own.
fn file_range(output: &mut Output, range: &api::FileContentLineRange, content: &str) {
    let lines: Vec<&str> = match content {
        "" => Vec::new(),
        content => content.split('\n').collect(),
    };
    let first = range.start.max(1);
    output.push_numbered(first, lines.iter().copied());
    // A read the client cut short at its size limit ends its range before the lines it holds; a
    // whole one ends the range after them. The limit counts every line of the file read so far,
    // so the line after the last one shown is usually an ordinary line.
    let shown = u64::try_from(lines.len()).unwrap_or(u64::MAX);
    let next = u64::from(first).saturating_add(shown);
    let cut_short = u64::from(range.end) < next.max(u64::from(first) + 1);
    if cut_short && !lines.is_empty() {
        output.push(
            LineKind::Note,
            format!(
                "The read stopped after line {}, at the size limit of one read. Read on with a \
                 line range that starts at line {next}.",
                next - 1
            ),
        );
    } else if cut_short {
        output.push(
            LineKind::Note,
            format!(
                "Nothing in the requested range could be shown, most likely because line {first} \
                 alone is over the size limit of one read (or line {first} is blank and the line \
                 after it is). To get past it, use a line range that starts at line {}.",
                u64::from(first) + 1
            ),
        );
    } else if lines.is_empty() {
        output.push(
            LineKind::Note,
            "No text in the requested range: it is past the end of the file, or it holds a single \
             blank line."
                .to_owned(),
        );
    }
}

/// The lines joined, up to [`MAX_RESULT_BYTES`], then a note on where they stopped.
fn capped(lines: &[Line]) -> String {
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        let separator = usize::from(!text.is_empty());
        if text.len() + separator + line.text.len() > MAX_RESULT_BYTES {
            text.push_str("\n\n");
            text.push_str(&cut_note(&lines[index..]));
            return text;
        }
        if separator == 1 {
            text.push('\n');
        }
        text.push_str(&line.text);
    }
    text
}

/// Says where the result stops, given the lines it leaves out.
fn cut_note(rest: &[Line]) -> String {
    let next = &rest[0];
    let mut note = format!("[Cut short at {MAX_RESULT_BYTES} bytes");
    let cut_part = match next.kind {
        LineKind::Numbered(number) => {
            let path = next.path;
            if fits_alone(next) {
                note.push_str(&format!(
                    ": {path} stops before line {number}. Read on with a line range that starts \
                     at line {number}."
                ));
            } else {
                note.push_str(&format!(
                    ": line {number} of {path} is longer than that on its own, so it is not shown."
                ));
                let following = number.checked_add(1);
                if let (Some(following), Some(line)) = (following, rest.get(1))
                    && line.part == next.part
                    && line.kind == LineKind::Numbered(following)
                {
                    note.push_str(&format!(
                        " Read on with a line range that starts at line {following}."
                    ));
                }
            }
            Some(next.part)
        }
        LineKind::Header | LineKind::Note => {
            note.push('.');
            None
        }
    };
    let mut not_shown: Vec<(usize, &str, Option<u32>)> = Vec::new();
    for line in rest.iter().filter(|line| Some(line.part) != cut_part) {
        let number = match line.kind {
            LineKind::Numbered(number) => Some(number),
            LineKind::Header | LineKind::Note => None,
        };
        match not_shown.last_mut() {
            Some((part, _, first)) if *part == line.part => *first = first.or(number),
            _ => not_shown.push((line.part, line.path, number)),
        }
    }
    if !not_shown.is_empty() {
        let not_shown: Vec<String> = not_shown
            .into_iter()
            .map(|(_, path, first)| match first {
                Some(first) if first > 1 => format!("{path} from line {first}"),
                Some(_) | None => path.to_owned(),
            })
            .collect();
        note.push_str(&format!(" Not shown: {}.", not_shown.join(", ")));
    }
    note.push(']');
    note
}

fn header(path: &str) -> String {
    format!("File: {path}")
}

/// Whether `line` fits in a result that holds nothing else but its file's header.
fn fits_alone(line: &Line) -> bool {
    header(line.path).len() + 1 + line.text.len() <= MAX_RESULT_BYTES
}

/// The images among the files `outcome` returns, each with the path of its file.
pub(super) fn images(outcome: &Outcome) -> Vec<(String, Image)> {
    let Outcome::ReadFiles(api::ReadFilesResult {
        result: Some(Read::AnyFilesSuccess(success)),
    }) = outcome
    else {
        return Vec::new();
    };
    success
        .files
        .iter()
        .filter_map(|file| {
            let Some(Content::BinaryContent(binary)) = &file.content else {
                return None;
            };
            let kind = image_kind(&binary.data)?;
            Some((binary.file_path.clone(), Image::new(kind, &binary.data)))
        })
        .collect()
}

/// The kind of image `data` holds, told by its first bytes, when the model can be shown it.
fn image_kind(data: &[u8]) -> Option<ImageKind> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageKind::Png),
        [0xFF, 0xD8, 0xFF, ..] => Some(ImageKind::Jpeg),
        [b'G', b'I', b'F', b'8', ..] => Some(ImageKind::Gif),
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
        ] => Some(ImageKind::WebP),
        _ => None,
    }
}

/// The kind of binary data, told by its first bytes, else by the file's extension.
fn binary_kind(path: &str, data: &[u8]) -> String {
    let kind = match (image_kind(data), data) {
        (Some(ImageKind::Png), _) => "PNG image",
        (Some(ImageKind::Jpeg), _) => "JPEG image",
        (Some(ImageKind::Gif), _) => "GIF image",
        (Some(ImageKind::WebP), _) => "WebP image",
        (None, [b'%', b'P', b'D', b'F', ..]) => "PDF document",
        (None, _) => {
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
