//! The text the model reads: the system prompt, the user messages rendered from a stored query and
//! its context, and the reminders the harness adds.

use std::collections::HashSet;
use std::fmt::Write as _;

use api::attachment::Value as AttachmentValue;
use chrono::{DateTime, SecondsFormat};
use warp_multi_agent_api as api;

use crate::chat_completions::wire::{Image, ImageKind, PART_SEPARATOR, UserContent};
use crate::command_session::PayloadOutcome;

const SYSTEM_TEMPLATE: &str = include_str!("system.md");
const CLI_SUBAGENT_TEMPLATE: &str = include_str!("cli_subagent.md");
const COMPACTION_PROMPT: &str = include_str!("compaction.md");

/// Opens the user message that stands in for the history a summary replaced.
const SUMMARY_HEADER: &str = "Summary of the earlier conversation\n\nThe messages before this \
     point were replaced by the summary below. The user still sees the whole conversation, so do \
     not mention that it was summarized.";

/// The tags the harness writes around and into user messages. The system prompt tells the model to
/// follow `system-reminder`, so text from the user or their machine must not open or close any of
/// them.
const HARNESS_TAGS: [&str; 6] = [
    "system-reminder",
    "environment",
    "attached_command",
    "selected_text",
    "attached_files",
    "running_command",
];

/// Follows an answer that was cut off, when the model is called again on that history.
pub(crate) const CUT_OFF_REMINDER: &str = "<system-reminder>Your previous response was cut off. \
     Continue from where it stopped, without repeating what you already wrote.</system-reminder>";

/// Takes the place of each image in a model input sent again to an endpoint that refused it.
pub(crate) const IMAGE_NOT_ACCEPTED: &str = "[An image was here. The model endpoint did not \
                                              accept image input, so it is not shown.]";

/// Takes the place of each image the user attached for the subagent, where the main model reads
/// what they said to it.
const IMAGE_SHOWN_BEFORE: &str = "[An image was attached here. It is not shown again.]";

/// Introduces the paths of attached files to a model that can read them.
const FILES_TO_READ: &str = "I attached these files. Read them with `read_files` when you need \
                             their contents.";

/// Introduces the paths of attached files to the subagent of a running command.
const FILES_OUT_OF_REACH: &str = "I attached these files. You see only their paths: none of your \
                                  tools reads files.";

pub(crate) struct PromptValues<'a> {
    pub(crate) product_name: &'a str,
    pub(crate) model_name: &'a str,
}

pub(crate) fn system_prompt(values: &PromptValues) -> String {
    render(SYSTEM_TEMPLATE, |slot| fill(values, slot))
}

/// The system prompt of the subagent that looks after a running command.
pub(crate) fn cli_subagent_prompt(values: &PromptValues) -> String {
    render(CLI_SUBAGENT_TEMPLATE, |slot| fill(values, slot))
}

/// The user message that asks the model for a summary of the conversation before it, with what the
/// user asked for in particular when `instructions` holds anything.
pub(crate) fn compaction_prompt(instructions: &str) -> String {
    let prompt = COMPACTION_PROMPT.trim();
    match instructions.trim() {
        "" => prompt.to_owned(),
        instructions => format!(
            "{prompt}{PART_SEPARATOR}The user asked for this in particular: {}",
            escape_harness_tags(instructions)
        ),
    }
}

/// The user message that stands in for the history `summary` replaced, with the environment
/// `context` records, as a first query carries it.
pub(crate) fn summary_message(summary: &str, context: Option<&api::InputContext>) -> UserContent {
    let mut message = format!(
        "{SUMMARY_HEADER}{PART_SEPARATOR}{}",
        escape_harness_tags(summary.trim())
    );
    if let Some(environment) = context.and_then(environment_message) {
        message.push_str(PART_SEPARATOR);
        message.push_str(&environment);
    }
    message.into()
}

fn fill<'a>(values: &PromptValues<'a>, slot: &str) -> Option<&'a str> {
    match slot {
        "product_name" => Some(values.product_name),
        "model_name" => Some(values.model_name),
        _ => None,
    }
}

/// Fills `{{slot}}` placeholders. `value` returns `None` for a slot it does not know, which stays
/// in the text as written: the prompt shows the model literal double braces. A section (a heading
/// and the lines up to the next heading, or the lines before the first heading) is left out when
/// any of its known slots is empty.
fn render<'a>(template: &str, value: impl Fn(&str) -> Option<&'a str>) -> String {
    let mut sections: Vec<Vec<_>> = Vec::new();
    for line in template.lines() {
        match sections.last_mut() {
            Some(section) if !line.starts_with('#') => section.push(line),
            _ => sections.push(vec![line]),
        }
    }
    let mut rendered = String::new();
    for section in sections {
        if let Some(text) = render_section(&section.join("\n"), &value) {
            rendered.push_str(&text);
            rendered.push('\n');
        }
    }
    rendered.trim().to_owned()
}

fn render_section<'a>(section: &str, value: &impl Fn(&str) -> Option<&'a str>) -> Option<String> {
    let mut rendered = String::with_capacity(section.len());
    let mut rest = section;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start..].find("}}") else {
            break;
        };
        let end = start + len + 2;
        match value(rest[start + 2..start + len].trim()) {
            Some("") => return None,
            Some(filled) => {
                rendered.push_str(&rest[..start]);
                rendered.push_str(filled);
            }
            None => rendered.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    rendered.push_str(rest);
    Some(rendered)
}

/// The environment the query was asked in, or `None` when the context records none of it.
pub(crate) fn environment_message(context: &api::InputContext) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(directory) = &context.directory {
        if !directory.pwd.is_empty() {
            lines.push(format!("Working directory: {}", directory.pwd));
        }
        if !directory.home.is_empty() {
            lines.push(format!("Home directory: {}", directory.home));
        }
    }
    if let Some(os) = &context.operating_system {
        let os = format!("{} {}", os.platform, os.distribution);
        if !os.trim().is_empty() {
            lines.push(format!("Operating system: {}", os.trim()));
        }
    }
    if let Some(shell) = &context.shell {
        let shell = format!("{} {}", shell.name, shell.version);
        if !shell.trim().is_empty() {
            lines.push(format!("Shell: {}", shell.trim()));
        }
    }
    if let Some(time) = context
        .current_time
        .as_ref()
        .and_then(|time| DateTime::from_timestamp(time.seconds, time.nanos.max(0) as u32))
    {
        lines.push(format!(
            "Current time: {}",
            time.to_rfc3339_opts(SecondsFormat::Secs, true)
        ));
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "Context about my environment, in case it is useful:\n<environment>\n{}\n</environment>\n\n\
         <system-reminder>Only bring up this environment context when it is directly relevant to \
         what I ask.</system-reminder>",
        escape_harness_tags(&lines.join("\n"))
    ))
}

/// The query followed by the command blocks, the text and the paths of the files the user attached
/// to it, then the images. The model input leaves out an image it cannot show, and says so.
pub(crate) fn query_message(query: &api::message::UserQuery) -> UserContent {
    query_content(query, FILES_TO_READ)
}

/// [`query_message`] for the subagent of a running command.
pub(crate) fn subagent_query_message(query: &api::message::UserQuery) -> UserContent {
    query_content(query, FILES_OUT_OF_REACH)
}

/// What the user said to the subagent with `query`, for the main model to read later.
pub(crate) fn said_to_subagent(query: &api::message::UserQuery) -> String {
    query_message(query)
        .with_images_as(IMAGE_SHOWN_BEFORE)
        .text()
}

fn query_content(query: &api::message::UserQuery, files_note: &str) -> UserContent {
    let mut message = escape_harness_tags(&query.query);
    let mut referenced: Vec<_> = query
        .referenced_attachments
        .iter()
        .filter_map(|(reference, attachment)| {
            let Some(AttachmentValue::ExecutedShellCommand(command)) = &attachment.value else {
                return None;
            };
            Some((reference, command))
        })
        .collect();
    referenced.sort_by_key(|(reference, _)| *reference);
    // A block that is both attached and referenced goes out once, under the reference the query
    // names.
    let mut seen = HashSet::new();
    referenced.retain(|(_, command)| {
        command.command_id.is_empty() || seen.insert(command.command_id.as_str())
    });
    #[allow(deprecated)]
    let attached_commands = query
        .context
        .iter()
        .flat_map(|context| &context.executed_shell_commands);
    for command in attached_commands {
        if command.command_id.is_empty() || seen.insert(command.command_id.as_str()) {
            push_command(&mut message, None, command);
        }
    }
    for (reference, command) in referenced {
        push_command(&mut message, Some(reference), command);
    }
    let selections = query
        .context
        .iter()
        .flat_map(|context| &context.selected_text);
    for selection in selections {
        let _ = write!(
            message,
            "\n\n<selected_text>\n{}\n</selected_text>",
            escape_harness_tags(&selection.text)
        );
    }
    push_files(&mut message, query, files_note);
    let mut images = Vec::new();
    let mut unsupported = 0;
    let mut empty = 0;
    for image in query.context.iter().flat_map(|context| &context.images) {
        if image.data.is_empty() {
            empty += 1;
            continue;
        }
        // The client names the type by the file's extension but encodes the image by its contents.
        let kind =
            ImageKind::sniff(&image.data).or_else(|| ImageKind::from_mime_type(&image.mime_type));
        match kind {
            Some(kind) => images.push(Image::new(kind, &image.data)),
            None => unsupported += 1,
        }
    }
    push_left_out(&mut message, unsupported, "of an unsupported type");
    push_left_out(&mut message, empty, "that could not be shown");
    if query.query.is_empty() && message.starts_with(PART_SEPARATOR) {
        message.drain(..PART_SEPARATOR.len());
    }
    let mut content = UserContent::from(message);
    for image in images {
        content.push_image(image);
    }
    content
}

/// Notes that the model input leaves out `count` attached images, which `which` describes.
fn push_left_out(message: &mut String, count: usize, which: &str) {
    match count {
        0 => {}
        1 => {
            let _ = write!(message, "\n\n[An attached image {which} was left out.]");
        }
        count => {
            let _ = write!(
                message,
                "\n\n[{count} attached images {which} were left out.]"
            );
        }
    }
}

/// Adds the paths of the files the query references, sorted by reference, after `note`. The client
/// sends a path without the file's contents.
fn push_files(message: &mut String, query: &api::message::UserQuery, note: &str) {
    let mut files: Vec<_> = query
        .referenced_attachments
        .iter()
        .filter_map(|(reference, attachment)| {
            let Some(AttachmentValue::FilePathReference(file)) = &attachment.value else {
                return None;
            };
            Some((reference, file.file_path.as_str()))
        })
        .filter(|(_, path)| !path.is_empty())
        .collect();
    if files.is_empty() {
        return;
    }
    files.sort_by_key(|(reference, _)| *reference);
    let paths: Vec<_> = files
        .into_iter()
        .map(|(_, path)| escape_harness_tags(path))
        .collect();
    let _ = write!(
        message,
        "\n\n<attached_files>\n{note}\n{}\n</attached_files>",
        paths.join("\n")
    );
}

/// The user message that shows the images the results of a round return, each after the path of
/// its file.
pub(crate) fn images_message(images: Vec<(String, Image)>) -> UserContent {
    let mut content =
        UserContent::from("[The images that read_files returned, each after its path.]".to_owned());
    for (path, image) in images {
        content.push_text(&format!("File: {}", escape_harness_tags(&path)));
        content.push_image(image);
    }
    content
}

/// The user message with what the user said to the command's watcher while a command ran, after
/// the result of the call that ran it. The watcher passed it on without an answer, so the model
/// answers it now. Each of `messages` is as [`said_to_subagent`] renders it.
pub(crate) fn said_while_running(messages: &[String]) -> UserContent {
    UserContent::from(format!(
        "While that command was running, I said:\n\n{}",
        messages.join(PART_SEPARATOR)
    ))
}

/// The user message that records the questions the user asked a helper about `command` while it
/// ran: `asked` in order, each as [`said_to_subagent`] renders it, then what the helper's subtask
/// left as it closed with `outcome`, the command's `result` and the helper's last message
/// `summary`, which is empty when the helper never answered, as when the questions were refused.
pub(crate) fn asked_while_running(
    command: &str,
    asked: &[String],
    result: &str,
    summary: &str,
    outcome: &PayloadOutcome,
) -> UserContent {
    let mut text = format!(
        "I was running this command in the terminal and asked a helper agent about it while it \
         ran:\n\n<running_command>\nCommand: {}\n</running_command>\n\n\
         What I asked the helper, in order:\n\n{}\n\n{}",
        escape_harness_tags(command),
        asked.join(PART_SEPARATOR),
        escape_harness_tags(result)
    );
    if !summary.is_empty() {
        let _ = write!(
            text,
            "\n\nThe helper's last message to me:\n\n{}",
            escape_harness_tags(summary)
        );
    }
    let closing = match outcome {
        PayloadOutcome::Ended | PayloadOutcome::Gone => {
            "The helper's work ended there, before it could tell me how things turned out. Tell \
             me now, briefly."
        }
        PayloadOutcome::Unseen if summary.is_empty() => {
            "The helper did not answer me. This is a record of what happened, not a request."
        }
        PayloadOutcome::Unseen => {
            "The helper has already answered me. This is a record of what happened, not a request."
        }
    };
    let _ = write!(text, "\n\n{closing}");
    UserContent::from(text)
}

fn push_command(
    message: &mut String,
    reference: Option<&str>,
    command: &api::ExecutedShellCommand,
) {
    let open = match reference {
        Some(reference) => format!("<attached_command reference=\"{reference}\">"),
        None => "<attached_command>".to_owned(),
    };
    let _ = write!(
        message,
        "\n\n{open}\nCommand: {}\nExit code: {}\nOutput:\n{}\n</attached_command>",
        escape_harness_tags(&command.command),
        command.exit_code,
        escape_harness_tags(&command.output)
    );
}

/// `text` with the `<` that opens any of [`HARNESS_TAGS`], or its closing tag, written as `&lt;`.
fn escape_harness_tags(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('<') {
        escaped.push_str(&rest[..index]);
        rest = &rest[index + 1..];
        let name = rest.strip_prefix('/').unwrap_or(rest);
        let starts_tag = HARNESS_TAGS.iter().any(|tag| {
            name.get(..tag.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(tag))
        });
        escaped.push_str(if starts_tag { "&lt;" } else { "<" });
    }
    escaped.push_str(rest);
    escaped
}

/// The kinds of context and attachments a query carries that the model input leaves out.
pub(crate) fn ignored_context(query: &api::message::UserQuery) -> Vec<&'static str> {
    let mut ignored = Vec::new();
    if let Some(context) = &query.context {
        let present = [
            ("codebases", !context.codebases.is_empty()),
            ("project_rules", !context.project_rules.is_empty()),
            ("git", context.git.is_some()),
            ("skills", context.updated_skills_context.is_some()),
            ("lsp_servers", context.updated_lsp_servers_context.is_some()),
            ("files", !context.files.is_empty()),
        ];
        ignored.extend(
            present
                .into_iter()
                .filter(|(_, present)| *present)
                .map(|(name, _)| name),
        );
    }
    for attachment in query.referenced_attachments.values() {
        #[allow(deprecated)]
        let kind = match &attachment.value {
            Some(
                AttachmentValue::ExecutedShellCommand(_) | AttachmentValue::FilePathReference(_),
            ) => continue,
            Some(AttachmentValue::PlainText(_)) => "plain_text_attachment",
            Some(AttachmentValue::RunningShellCommand(_)) => "running_command_attachment",
            Some(AttachmentValue::DriveObject(_)) => "drive_object_attachment",
            Some(AttachmentValue::DiffHunk(_)) => "diff_hunk_attachment",
            Some(AttachmentValue::DiffSet(_)) => "diff_set_attachment",
            Some(AttachmentValue::DocumentContent(_)) => "document_attachment",
            None => "unknown_attachment",
        };
        if !ignored.contains(&kind) {
            ignored.push(kind);
        }
    }
    ignored
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
