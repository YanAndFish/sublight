use std::collections::HashMap;

use prost::Message as _;
use warp_multi_agent_api as api;

use super::chat_messages;
use crate::chat_completions::wire::ChatMessage;
use api::message::Message as Kind;

fn message(request_id: &str, kind: Kind) -> api::Message {
    api::Message {
        task_id: "root".to_owned(),
        request_id: request_id.to_owned(),
        message: Some(kind),
        ..Default::default()
    }
}

fn query(text: &str) -> Kind {
    Kind::UserQuery(api::message::UserQuery {
        query: text.to_owned(),
        ..Default::default()
    })
}

fn output(text: &str) -> Kind {
    Kind::AgentOutput(api::message::AgentOutput {
        text: text.to_owned(),
    })
}

fn user(content: &str) -> ChatMessage {
    ChatMessage::User {
        content: content.to_owned(),
    }
}

fn assistant(content: &str) -> ChatMessage {
    ChatMessage::Assistant {
        content: content.to_owned(),
    }
}

fn system() -> ChatMessage {
    ChatMessage::System {
        content: "system".to_owned(),
    }
}

#[test]
fn the_output_of_one_request_is_one_assistant_message() {
    let history = [
        message("r1", query("first")),
        message(
            "r1",
            Kind::AgentReasoning(api::message::AgentReasoning {
                reasoning: "hidden".to_owned(),
                finished_duration: None,
            }),
        ),
        message("r1", output("Hello")),
        message("r1", output(", world")),
        message("r2", output("A resumed answer")),
        message("r2", output("")),
        message("r3", query("second")),
        message("r3", query("third, after a failed turn")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("first"),
            assistant("Hello, world"),
            assistant("A resumed answer"),
            user("second"),
            user("third, after a failed turn"),
        ]
    );
}

#[test]
fn tool_messages_from_older_conversations_are_left_out() {
    let history = [
        message("r1", query("list files")),
        message("r1", output("Running ls.")),
        message(
            "r1",
            Kind::ToolCall(api::message::ToolCall {
                tool_call_id: "call-1".to_owned(),
                tool: None,
            }),
        ),
        message(
            "r2",
            Kind::ToolCallResult(api::message::ToolCallResult {
                tool_call_id: "call-1".to_owned(),
                context: None,
                result: None,
            }),
        ),
        message("r2", output("Two files.")),
        api::Message::default(),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("list files"),
            assistant("Running ls."),
            assistant("Two files."),
        ]
    );
}

#[test]
fn a_restored_history_rebuilds_the_same_input() {
    let attachment = |command: &str| api::Attachment {
        value: Some(api::attachment::Value::ExecutedShellCommand(
            api::ExecutedShellCommand {
                command: command.to_owned(),
                ..Default::default()
            },
        )),
    };
    let referenced_attachments: HashMap<_, _> = (0..16)
        .map(|n| (format!("<block:{n}>"), attachment(&format!("echo {n}"))))
        .collect();
    let history = [message(
        "r1",
        Kind::UserQuery(api::message::UserQuery {
            query: "compare these".to_owned(),
            referenced_attachments,
            ..Default::default()
        }),
    )];
    let restored: Vec<_> = history
        .iter()
        .map(|message| api::Message::decode(message.encode_to_vec().as_slice()).unwrap())
        .collect();

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        chat_messages("system".to_owned(), &restored)
    );
}
