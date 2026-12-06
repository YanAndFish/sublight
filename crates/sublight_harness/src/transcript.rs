//! Rebuilds the model input from stored task messages alone. Nothing else feeds it, so a later
//! request's input extends an earlier one's, and a restored conversation rebuilds the same input.

use api::message::Message as Kind;
use warp_multi_agent_api as api;

use crate::chat_completions::wire::ChatMessage;
use crate::prompt;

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
            // Reasoning is not sent back to the model.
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
    messages
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
