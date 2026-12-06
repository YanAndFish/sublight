//! Rebuilds the model input from stored task messages alone. Nothing else feeds it, so a restored
//! conversation rebuilds the same input.

use api::message::Message as Kind;
use warp_multi_agent_api as api;

use crate::chat_completions::wire::ChatMessage;
use crate::prompt;

const PART_SEPARATOR: &str = "\n\n";

/// The model input for `history`, which holds a user query: the system message, then user and
/// assistant messages in turn, ending with a user message.
///
/// A later request's input repeats an earlier one's, less a closing cut-off reminder, and may add
/// text to the end of the last message it repeats: a query after a failed turn joins the failed
/// turn's user message, and a resumed answer joins the answer it continues.
pub(crate) fn chat_messages(system_prompt: String, history: &[api::Message]) -> Vec<ChatMessage> {
    let mut messages = vec![ChatMessage::System {
        content: system_prompt,
    }];
    // The request whose output the last assistant message holds, while nothing else followed it.
    let mut assistant_request: Option<&str> = None;
    let mut skipped = 0;
    for message in history {
        let Some(kind) = &message.message else {
            skipped += 1;
            continue;
        };
        match kind {
            Kind::UserQuery(query) => {
                assistant_request = None;
                if let Some(environment) =
                    query.context.as_ref().and_then(prompt::environment_message)
                {
                    messages.push(ChatMessage::User {
                        content: environment,
                    });
                }
                messages.push(ChatMessage::User {
                    content: prompt::query_message(query),
                });
            }
            Kind::AgentOutput(output) if output.text.is_empty() => {}
            Kind::AgentOutput(output) => match (assistant_request, messages.last_mut()) {
                (Some(request_id), Some(ChatMessage::Assistant { content }))
                    if request_id == message.request_id =>
                {
                    content.push_str(&output.text);
                }
                _ => {
                    messages.push(ChatMessage::Assistant {
                        content: output.text.clone(),
                    });
                    assistant_request = Some(&message.request_id);
                }
            },
            Kind::AgentReasoning(_) => {}
            Kind::ToolCall(_)
            | Kind::ToolCallResult(_)
            | Kind::ServerEvent(_)
            | Kind::SystemQuery(_)
            | Kind::UpdateTodos(_)
            | Kind::Summarization(_)
            | Kind::CodeReview(_)
            | Kind::UpdateReviewComments(_)
            | Kind::WebSearch(_)
            | Kind::WebFetch(_)
            | Kind::DebugOutput(_)
            | Kind::ArtifactEvent(_)
            | Kind::InvokeSkill(_)
            | Kind::MessagesReceivedFromAgents(_)
            | Kind::ModelUsed(_)
            | Kind::EventsFromAgents(_)
            | Kind::PassiveSuggestionResult(_)
            | Kind::OrchestrationConfigSnapshot(_)
            | Kind::RequestMetadata(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        log::debug!("Left {skipped} stored message(s) out of the model input");
    }
    alternate(messages)
}

/// Joins adjacent messages of one role and follows a closing assistant message with a user message.
/// Strict chat templates and some endpoints reject two user or two assistant messages in a row, or
/// an input that ends with the assistant's.
fn alternate(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut alternating: Vec<ChatMessage> = Vec::with_capacity(messages.len() + 1);
    for message in messages {
        match (alternating.last_mut(), message) {
            (Some(ChatMessage::User { content }), ChatMessage::User { content: part })
            | (
                Some(ChatMessage::Assistant { content }),
                ChatMessage::Assistant { content: part },
            ) => {
                content.push_str(PART_SEPARATOR);
                content.push_str(&part);
            }
            (_, message) => alternating.push(message),
        }
    }
    // The client resumes a conversation after an error or after the user stopped an answer, so an
    // assistant message last is an answer that was cut off.
    if let Some(ChatMessage::Assistant { .. }) = alternating.last() {
        alternating.push(ChatMessage::User {
            content: prompt::CUT_OFF_REMINDER.to_owned(),
        });
    }
    alternating
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
