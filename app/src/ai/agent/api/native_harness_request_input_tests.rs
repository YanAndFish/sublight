//! What an in-process harness receives as a request's input: the inputs carry no task ids, so
//! the harness has to place each one in the task tree itself.

use std::collections::HashMap;
use std::sync::Arc;

use warp_core::command::ExitCode;
use warp_multi_agent_api as api;
use warp_multi_agent_api::request::input::user_inputs::user_input::Input as UserInput;

use super::convert_to::convert_input;
use crate::ai::agent::task::TaskId;
use crate::ai::agent::{
    AIAgentActionId, AIAgentActionResult, AIAgentActionResultType, AIAgentInput,
    RequestCommandOutputResult, RunningCommand, UserQueryMode,
};
use crate::terminal::model::block::BlockId;

fn user_inputs(inputs: Vec<AIAgentInput>) -> Vec<UserInput> {
    let Some(api::request::input::Type::UserInputs(user_inputs)) =
        convert_input(inputs).expect("the input converts").r#type
    else {
        panic!("expected user inputs");
    };
    user_inputs
        .inputs
        .into_iter()
        .map(|input| input.input.expect("an input"))
        .collect()
}

fn user_query(query: &str, running_command: Option<RunningCommand>) -> AIAgentInput {
    AIAgentInput::UserQuery {
        query: query.to_owned(),
        context: Default::default(),
        static_query_type: None,
        referenced_attachments: HashMap::new(),
        user_query_mode: UserQueryMode::default(),
        running_command,
        intended_agent: None,
        base: None,
    }
}

fn command_result(result: RequestCommandOutputResult) -> AIAgentInput {
    AIAgentInput::ActionResult {
        result: AIAgentActionResult {
            id: AIAgentActionId::from("call-1".to_owned()),
            task_id: TaskId::new("cli-1".to_owned()),
            result: AIAgentActionResultType::RequestCommandOutput(result),
        },
        context: Arc::new([]),
    }
}

#[test]
fn a_typed_query_arrives_as_a_user_query() {
    let inputs = user_inputs(vec![user_query("say hello", None)]);
    let [UserInput::UserQuery(query)] = inputs.as_slice() else {
        panic!("expected one user query: {inputs:?}");
    };
    assert_eq!(query.query, "say hello");
}

#[test]
fn a_finished_command_arrives_as_a_tool_call_result_keyed_by_tool_call_id() {
    let inputs = user_inputs(vec![command_result(
        RequestCommandOutputResult::Completed {
            block_id: BlockId::from("blk-1".to_owned()),
            command: "ls".to_owned(),
            output: "a.txt\n".to_owned(),
            exit_code: ExitCode::from(0),
            start_ts: None,
            completed_ts: None,
        },
    )]);
    let [UserInput::ToolCallResult(result)] = inputs.as_slice() else {
        panic!("expected one tool call result: {inputs:?}");
    };
    assert_eq!(result.tool_call_id, "call-1");
    let Some(api::request::input::tool_call_result::Result::RunShellCommand(shell)) =
        &result.result
    else {
        panic!("expected a shell result: {result:?}");
    };
    assert_eq!(shell.command, "ls");
    let Some(api::run_shell_command_result::Result::CommandFinished(finished)) = &shell.result
    else {
        panic!("expected a finished command: {shell:?}");
    };
    assert_eq!(finished.output, "a.txt\n");
    assert_eq!(finished.exit_code, 0);
    assert_eq!(finished.command_id, "blk-1");
}

#[test]
fn a_command_still_running_after_the_timeout_arrives_as_a_snapshot_with_its_command_id() {
    let inputs = user_inputs(vec![command_result(
        RequestCommandOutputResult::LongRunningCommandSnapshot {
            block_id: BlockId::from("blk-1".to_owned()),
            command: "npm run dev".to_owned(),
            grid_contents: "listening on 3000".to_owned(),
            cursor: String::new(),
            is_alt_screen_active: false,
            activity: None,
        },
    )]);
    let [UserInput::ToolCallResult(result)] = inputs.as_slice() else {
        panic!("expected one tool call result: {inputs:?}");
    };
    let Some(api::request::input::tool_call_result::Result::RunShellCommand(shell)) =
        &result.result
    else {
        panic!("expected a shell result: {result:?}");
    };
    let Some(api::run_shell_command_result::Result::LongRunningCommandSnapshot(snapshot)) =
        &shell.result
    else {
        panic!("expected a snapshot: {shell:?}");
    };
    assert_eq!(snapshot.command_id, "blk-1");
    assert_eq!(snapshot.output, "listening on 3000");
}

#[test]
fn a_query_during_a_running_command_arrives_as_a_cli_agent_user_query() {
    let inputs = user_inputs(vec![user_query(
        "what is it doing",
        Some(RunningCommand {
            command: "npm run dev".to_owned(),
            block_id: BlockId::from("blk-9".to_owned()),
            grid_contents: "listening on 3000".to_owned(),
            cursor: String::new(),
            requested_command_id: Some(AIAgentActionId::from("call-1".to_owned())),
            is_alt_screen_active: false,
        }),
    )]);
    let [UserInput::CliAgentUserQuery(query)] = inputs.as_slice() else {
        panic!("expected one CLI agent user query: {inputs:?}");
    };
    let user_query = query.user_query.as_ref().expect("the query");
    assert_eq!(user_query.query, "what is it doing");
    assert_eq!(user_query.intended_agent, api::AgentType::Cli as i32);
    let running_command = query.running_command.as_ref().expect("the running command");
    assert_eq!(running_command.command, "npm run dev");
    let snapshot = running_command.snapshot.as_ref().expect("a snapshot");
    assert_eq!(snapshot.command_id, "blk-9");
    assert_eq!(snapshot.output, "listening on 3000");
    assert_eq!(query.run_shell_command_tool_call_id, "call-1");
}
