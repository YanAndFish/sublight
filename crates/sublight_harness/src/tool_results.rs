//! Tool call results: from the request into the task history, and the calls still waiting for one.

use std::collections::HashSet;

use api::message::Message as Kind;
use api::message::tool_call_result::Result as Stored;
use api::request::input::tool_call_result::Result as Sent;
use warp_multi_agent_api as api;

use crate::server_data::ServerData;

/// The history's form of a result the client sent. The two oneofs number their fields
/// differently, so they are matched by name.
#[allow(deprecated)]
pub(crate) fn to_history(result: Sent) -> Stored {
    match result {
        Sent::RunShellCommand(result) => Stored::RunShellCommand(result),
        Sent::ReadFiles(result) => Stored::ReadFiles(result),
        Sent::SearchCodebase(result) => Stored::SearchCodebase(result),
        Sent::ApplyFileDiffs(result) => Stored::ApplyFileDiffs(result),
        Sent::SuggestPlan(result) => Stored::SuggestPlan(result),
        Sent::SuggestCreatePlan(result) => Stored::SuggestCreatePlan(result),
        Sent::Grep(result) => Stored::Grep(result),
        Sent::FileGlob(result) => Stored::FileGlob(result),
        Sent::ReadMcpResource(result) => Stored::ReadMcpResource(result),
        Sent::CallMcpTool(result) => Stored::CallMcpTool(result),
        Sent::WriteToLongRunningShellCommand(result) => {
            Stored::WriteToLongRunningShellCommand(result)
        }
        Sent::SuggestNewConversation(result) => Stored::SuggestNewConversation(result),
        Sent::FileGlobV2(result) => Stored::FileGlobV2(result),
        Sent::SuggestPrompt(result) => Stored::SuggestPrompt(result),
        Sent::OpenCodeReview(result) => Stored::OpenCodeReview(result),
        Sent::InitProject(result) => Stored::InitProject(result),
        Sent::ReadDocuments(result) => Stored::ReadDocuments(result),
        Sent::EditDocuments(result) => Stored::EditDocuments(result),
        Sent::CreateDocuments(result) => Stored::CreateDocuments(result),
        Sent::ReadShellCommandOutput(result) => Stored::ReadShellCommandOutput(result),
        Sent::UseComputer(result) => Stored::UseComputer(result),
        Sent::InsertReviewComments(result) => Stored::InsertReviewComments(result),
        Sent::RequestComputerUse(result) => Stored::RequestComputerUseResult(result),
        Sent::ReadSkill(result) => Stored::ReadSkill(result),
        Sent::FetchConversation(result) => Stored::FetchConversation(result),
        Sent::SendMessageToAgent(result) => Stored::SendMessageToAgent(result),
        Sent::TransferShellCommandControlToUser(result) => {
            Stored::TransferShellCommandControlToUser(result)
        }
        Sent::AskUserQuestion(result) => Stored::AskUserQuestion(result),
        Sent::UploadFileArtifact(result) => Stored::UploadFileArtifact(result),
        Sent::RunAgentsResult(result) => Stored::RunAgentsResult(result),
        Sent::WaitForEvents(result) => Stored::WaitForEvents(result),
        Sent::StartRecording(result) => Stored::StartRecording(result),
        Sent::StopRecording(result) => Stored::StopRecording(result),
        Sent::DeniedByHook(result) => Stored::DeniedByHook(result),
    }
}

/// A call that no result answers.
pub(crate) struct Unanswered {
    pub(crate) tool_call_id: String,
    /// The request that sent the call, when it is a read the harness sent itself to wait for a
    /// command.
    pub(crate) wait_request_id: Option<String>,
}

/// The calls in `history` that no result answers, in call order. Only the calls the model input
/// accounts for count, the model's own and the reads the harness sent to wait for one: the input
/// leaves out the others together with their results.
pub(crate) fn unanswered(history: &[api::Message]) -> Vec<Unanswered> {
    let answered = answered(history);
    history
        .iter()
        .filter_map(|message| match message.message.as_ref()? {
            Kind::ToolCall(call) if !answered.contains(call.tool_call_id.as_str()) => {
                let data = ServerData::read(&message.server_message_data);
                (data.model_call.is_some() || data.wait.is_some()).then(|| Unanswered {
                    tool_call_id: call.tool_call_id.clone(),
                    wait_request_id: data.wait.map(|_| message.request_id.clone()),
                })
            }
            Kind::ToolCall(_)
            | Kind::ToolCallResult(_)
            | Kind::UserQuery(_)
            | Kind::AgentOutput(_)
            | Kind::AgentReasoning(_)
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
            | Kind::RequestMetadata(_) => None,
        })
        .collect()
}

/// The ids of the calls that a result in `history` answers.
pub(crate) fn answered(history: &[api::Message]) -> HashSet<&str> {
    history
        .iter()
        .filter_map(|message| match message.message.as_ref()? {
            Kind::ToolCallResult(result) => Some(result.tool_call_id.as_str()),
            Kind::UserQuery(_)
            | Kind::AgentOutput(_)
            | Kind::AgentReasoning(_)
            | Kind::ToolCall(_)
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
            | Kind::RequestMetadata(_) => None,
        })
        .collect()
}
