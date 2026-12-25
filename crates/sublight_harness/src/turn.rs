//! Reads what one request asks for: which conversation, which root task, and which input.

use api::request::input::user_inputs::user_input::Input as UserInputKind;
use api::request::input::{CliAgentUserQuery, ToolCallResult, Type as InputType};
use warp_multi_agent_api as api;

use crate::tool_results;

pub(crate) struct Turn {
    pub(crate) conversation_token: Option<String>,
    pub(crate) root: Root,
    pub(crate) input: TurnInput,
    /// The tools the client declared, as `ToolType` values.
    pub(crate) supported_tools: Vec<i32>,
    /// The tools the client declared for the CLI agent, the subagent of a running command.
    pub(crate) cli_agent_tools: Vec<i32>,
}

impl Turn {
    /// Whether the request is `/compact`, which wants a summary and no answer.
    pub(crate) fn wants_only_a_summary(&self) -> bool {
        matches!(self.input, TurnInput::Summarize { .. })
    }
}

pub(crate) enum Root {
    /// The first request of a conversation: the client's root task is optimistic, so the harness
    /// creates it.
    New,
    Existing {
        id: String,
        history: Vec<api::Message>,
        /// The other tasks the request carries: the client sends a subtask while a Subagent call
        /// that no result answers names it.
        subtasks: Vec<api::Task>,
    },
    /// The request carries tasks but none of them is a root.
    Missing,
}

pub(crate) enum TurnInput {
    /// Inputs to write back to the root task before the model is called.
    New {
        items: Vec<NewInput>,
        context: Option<Box<api::InputContext>>,
    },
    /// Call the model on the history as it stands.
    Resume {
        /// Read only for the shell the session runs now, and for the command whose end made the
        /// client resume. Neither written back nor shown to the model, so a retry sends the model
        /// input of the request it retries.
        context: Option<Box<api::InputContext>>,
    },
    /// Replace the history with a summary, focused by what the user asked for in particular, if
    /// anything.
    Summarize {
        instructions: String,
        /// Read only for the shell the session runs now, as for a resume.
        context: Option<Box<api::InputContext>>,
    },
    /// Anything the harness cannot answer; the name identifies the kind in logs and card codes.
    Unsupported(&'static str),
}

pub(crate) enum NewInput {
    UserQuery(Box<api::request::input::UserQuery>),
    /// A question about the command that runs in the terminal, which the client asks while no
    /// subtask watches the command.
    CommandQuestion(Box<CommandQuestion>),
    ToolCallResult {
        tool_call_id: String,
        result: Box<api::message::tool_call_result::Result>,
    },
}

pub(crate) struct CommandQuestion {
    pub(crate) query: api::request::input::UserQuery,
    /// The command line that runs.
    pub(crate) command: String,
    /// The command as the client saw it when the user asked; it names the command.
    pub(crate) snapshot: api::LongRunningShellCommandSnapshot,
    /// The `run_shell_command` call that ran the command, when the model ran it; empty otherwise.
    pub(crate) for_call: String,
}

impl Turn {
    pub(crate) fn from_request(request: api::Request) -> Self {
        let conversation_token = request
            .metadata
            .map(|metadata| metadata.conversation_id)
            .filter(|token| !token.is_empty());
        let (supported_tools, cli_agent_tools) = request
            .settings
            .map(|settings| (settings.supported_tools, settings.supported_cli_agent_tools))
            .unwrap_or_default();
        let tasks = request
            .task_context
            .map(|context| context.tasks)
            .unwrap_or_default();
        let (context, input_type) = match request.input {
            Some(input) => (input.context, input.r#type),
            None => (None, None),
        };
        Self {
            conversation_token,
            root: root(tasks),
            input: turn_input(input_type, context),
            supported_tools,
            cli_agent_tools,
        }
    }
}

fn root(tasks: Vec<api::Task>) -> Root {
    if tasks.is_empty() {
        return Root::New;
    }
    let (roots, subtasks): (Vec<_>, Vec<_>) = tasks.into_iter().partition(|task| {
        task.dependencies
            .as_ref()
            .is_none_or(|dependencies| dependencies.parent_task_id.is_empty())
    });
    let Some(root) = roots.into_iter().next() else {
        return Root::Missing;
    };
    Root::Existing {
        id: root.id,
        history: root.messages,
        subtasks,
    }
}

#[allow(deprecated)]
fn turn_input(input_type: Option<InputType>, context: Option<api::InputContext>) -> TurnInput {
    let Some(input_type) = input_type else {
        return TurnInput::Unsupported("missing_input");
    };
    let user_inputs = match input_type {
        InputType::UserInputs(user_inputs) => user_inputs,
        InputType::ResumeConversation(_) => {
            return TurnInput::Resume {
                context: context.map(Box::new),
            };
        }
        InputType::QueryWithCannedResponse(_) => {
            return TurnInput::Unsupported("query_with_canned_response");
        }
        InputType::AutoCodeDiffQuery(_) => return TurnInput::Unsupported("auto_code_diff_query"),
        InputType::InitProjectRules(_) => return TurnInput::Unsupported("init_project_rules"),
        InputType::GeneratePassiveSuggestions(_) => {
            return TurnInput::Unsupported("generate_passive_suggestions");
        }
        InputType::CreateNewProject(_) => return TurnInput::Unsupported("create_new_project"),
        InputType::CloneRepository(_) => return TurnInput::Unsupported("clone_repository"),
        InputType::CodeReview(_) => return TurnInput::Unsupported("code_review"),
        InputType::SummarizeConversation(summarize) => {
            return TurnInput::Summarize {
                instructions: summarize.prompt,
                context: context.map(Box::new),
            };
        }
        InputType::CreateEnvironment(_) => return TurnInput::Unsupported("create_environment"),
        InputType::FetchReviewComments(_) => {
            return TurnInput::Unsupported("fetch_review_comments");
        }
        InputType::StartFromAmbientRunPrompt(_) => {
            return TurnInput::Unsupported("start_from_ambient_run_prompt");
        }
        InputType::InvokeSkill(_) => return TurnInput::Unsupported("invoke_skill"),
        InputType::UserQuery(_) => return TurnInput::Unsupported("legacy_user_query"),
        InputType::ToolCallResult(_) => return TurnInput::Unsupported("legacy_tool_call_result"),
    };
    if user_inputs.inputs.is_empty() {
        return TurnInput::Unsupported("empty_user_inputs");
    }
    let mut items = Vec::with_capacity(user_inputs.inputs.len());
    for user_input in user_inputs.inputs {
        let item = match user_input.input {
            Some(UserInputKind::UserQuery(query)) => NewInput::UserQuery(Box::new(query)),
            Some(UserInputKind::ToolCallResult(ToolCallResult {
                tool_call_id,
                result: Some(result),
            })) => NewInput::ToolCallResult {
                tool_call_id,
                result: Box::new(tool_results::to_history(result)),
            },
            Some(UserInputKind::ToolCallResult(ToolCallResult { result: None, .. })) => {
                return TurnInput::Unsupported("empty_tool_call_result");
            }
            Some(UserInputKind::CliAgentUserQuery(asked)) => match command_question(asked) {
                Some(question) => NewInput::CommandQuestion(Box::new(question)),
                None => return TurnInput::Unsupported("cli_agent_user_query"),
            },
            Some(UserInputKind::MessagesReceivedFromAgents(_)) => {
                return TurnInput::Unsupported("messages_received_from_agents");
            }
            Some(UserInputKind::EventsFromAgents(_)) => {
                return TurnInput::Unsupported("events_from_agents");
            }
            Some(UserInputKind::PassiveSuggestionResult(_)) => {
                return TurnInput::Unsupported("passive_suggestion_result");
            }
            Some(UserInputKind::OrchestrationConfigUpdate(_)) => {
                return TurnInput::Unsupported("orchestration_config_update");
            }
            Some(UserInputKind::ConversationHandoff(_)) => {
                return TurnInput::Unsupported("conversation_handoff");
            }
            Some(UserInputKind::AgentWake(_)) => return TurnInput::Unsupported("agent_wake"),
            None => return TurnInput::Unsupported("unknown_user_input"),
        };
        items.push(item);
    }
    let prompts = items
        .iter()
        .filter(|item| !matches!(item, NewInput::ToolCallResult { .. }));
    let asks = items
        .iter()
        .any(|item| matches!(item, NewInput::CommandQuestion(_)));
    // Two agents would have to answer in one stream. The client sends one prompt a request.
    if asks && prompts.count() > 1 {
        return TurnInput::Unsupported("cli_agent_user_query_with_another_prompt");
    }
    TurnInput::New {
        items,
        context: context.map(Box::new),
    }
}

/// The question `asked` carries, or `None` when it carries no question or names no command.
fn command_question(asked: CliAgentUserQuery) -> Option<CommandQuestion> {
    let api::RunningShellCommand { command, snapshot } = asked.running_command?;
    let snapshot = snapshot.filter(|snapshot| !snapshot.command_id.is_empty())?;
    Some(CommandQuestion {
        query: asked.user_query?,
        command,
        snapshot,
        for_call: asked.run_shell_command_tool_call_id,
    })
}
