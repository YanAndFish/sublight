//! The text the model reads: the system prompt, the user messages rendered from a stored query and
//! its context, and the reminders the harness adds.

use std::collections::HashSet;
use std::fmt::Write as _;

use api::attachment::Value as AttachmentValue;
use chrono::{DateTime, SecondsFormat};
use warp_multi_agent_api as api;

const SYSTEM_TEMPLATE: &str = include_str!("system.md");

/// The tags the harness writes around and into user messages. The system prompt tells the model to
/// follow `system-reminder`, so text from the user or their machine must not open or close any of
/// them.
const HARNESS_TAGS: [&str; 4] = [
    "system-reminder",
    "environment",
    "attached_command",
    "selected_text",
];

/// Follows an answer that was cut off, when the model is called again on that history.
pub(crate) const CUT_OFF_REMINDER: &str = "<system-reminder>Your previous response was cut off. \
     Continue from where it stopped, without repeating what you already wrote.</system-reminder>";

pub(crate) struct PromptValues<'a> {
    pub(crate) product_name: &'a str,
    pub(crate) model_name: &'a str,
}

pub(crate) fn system_prompt(values: &PromptValues) -> String {
    render(SYSTEM_TEMPLATE, |slot| match slot {
        "product_name" => Some(values.product_name),
        "model_name" => Some(values.model_name),
        _ => None,
    })
}

/// Fills `{{slot}}` placeholders. `value` returns `None` for a slot it does not know, which stays
/// in the text as written: the prompt shows the model literal double braces. A section (a heading
/// and the lines up to the next heading, or the lines before the first heading) is left out when
/// any of its known slots is empty.
fn render<'a>(template: &str, value: impl Fn(&str) -> Option<&'a str>) -> String {
    let mut sections: Vec<Vec<&str>> = Vec::new();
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

/// The query followed by the command blocks and the text the user attached to it.
pub(crate) fn query_message(query: &api::message::UserQuery) -> String {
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
    message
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
            ("images", !context.images.is_empty()),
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
            Some(AttachmentValue::ExecutedShellCommand(_)) => continue,
            Some(AttachmentValue::PlainText(_)) => "plain_text_attachment",
            Some(AttachmentValue::RunningShellCommand(_)) => "running_command_attachment",
            Some(AttachmentValue::DriveObject(_)) => "drive_object_attachment",
            Some(AttachmentValue::DiffHunk(_)) => "diff_hunk_attachment",
            Some(AttachmentValue::DiffSet(_)) => "diff_set_attachment",
            Some(AttachmentValue::DocumentContent(_)) => "document_attachment",
            Some(AttachmentValue::FilePathReference(_)) => "file_reference_attachment",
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
