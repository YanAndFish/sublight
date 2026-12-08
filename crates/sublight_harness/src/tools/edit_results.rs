//! The texts of the results that `edit_files` and `create_file` share: the client applies both
//! through its `ApplyFileDiffs` action and answers both with an `ApplyFileDiffsResult`.

use api::apply_file_diffs_result::{Result as Applied, Success};
use serde_json::{Map, Value};
use warp_multi_agent_api as api;

use super::quoted;
use super::read_files::{LineKind, Output, whole_file};

/// The client writes nothing before every search text has matched and every file has been found
/// or found missing as the call expects, but it saves the files of an accepted change one by one,
/// without rolling back the ones saved before a failure.
const NOT_WRITTEN: &str = "When a search text does not match, or a file is missing, already \
                           exists or cannot be read, nothing of the call is written. When a file \
                           fails to save, the other files of the call may have been saved: read \
                           them before you try again.";

/// The text of `result`, which begins with `applied` when the change was saved.
pub(super) fn text(result: &api::ApplyFileDiffsResult, applied: &str) -> String {
    match &result.result {
        Some(Applied::Success(success)) => saved(success, applied),
        Some(Applied::Error(error)) => {
            format!("Error: {}\n\n{NOT_WRITTEN}", quoted(&error.message))
        }
        None => "Error: the change returned no result.".to_owned(),
    }
}

/// Each saved file as it now reads where it changed, numbered like a `read_files` result. The
/// client sends the changed lines with the lines around them, or a whole file when it created or
/// replaced one or found no changed lines. The files the user edited are named before the lines,
/// where cutting a long result cannot drop them.
fn saved(success: &Success, applied: &str) -> String {
    let mut output = Output::default();
    let mut edited_by_user = Vec::new();
    for updated in &success.updated_files_v2 {
        let Some(file) = &updated.file else {
            continue;
        };
        output.start(&file.file_path);
        if updated.was_edited_by_user && !edited_by_user.contains(&file.file_path.as_str()) {
            edited_by_user.push(file.file_path.as_str());
        }
        match &file.line_range {
            None => whole_file(&mut output, &file.content),
            Some(range) => changed_part(&mut output, range.start, &file.content),
        }
    }
    let mut text = applied.to_owned();
    if !edited_by_user.is_empty() {
        text.push_str(&format!(
            "\n\nThe user edited your change while reviewing it, in: {}. Those files as they are \
             now are what counts, not what you sent: do not change them back.",
            edited_by_user.join(", ")
        ));
    }
    if !output.is_empty() {
        text.push_str("\n\n");
        text.push_str(&output.text());
    }
    if !success.deleted_files.is_empty() {
        let deleted: Vec<&str> = success
            .deleted_files
            .iter()
            .map(|deleted| deleted.file_path.as_str())
            .collect();
        text.push_str(&format!("\n\nDeleted: {}", deleted.join(", ")));
    }
    text
}

/// The lines of a changed part, numbered from `start` by the lines received: the end of the
/// client's range may run past the end of the file.
fn changed_part(output: &mut Output, start: u32, content: &str) {
    if content.is_empty() {
        output.push(
            LineKind::Note,
            "Nothing to show here: the file is empty now, or this part of it is a single blank \
             line."
                .to_owned(),
        );
        return;
    }
    output.push_numbered(start.max(1), content.split('\n'));
}

/// A change without a result was most likely rejected or cancelled before it was written. The
/// client also drops the result of a change cancelled while its files were being saved, and the
/// history shows no difference.
pub(super) fn no_result(_: &Map<String, Value>) -> String {
    "The call has no result. Most likely the user rejected or cancelled the change and nothing was \
     written. It may also have been accepted and saved just before the conversation was cancelled. \
     Read the file before you send the change again, or ask the user."
        .to_owned()
}

#[cfg(test)]
#[path = "edit_results_tests.rs"]
mod tests;
