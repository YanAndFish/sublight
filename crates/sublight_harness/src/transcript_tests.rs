use std::collections::HashMap;

use api::message::Message as Kind;
use prost::Message as _;
use warp_multi_agent_api as api;

use super::chat_messages;
use crate::chat_completions::wire::ChatMessage;
use crate::prompt;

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
fn adjacent_messages_of_one_role_become_one() {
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
        message("r4", query("third, after a failed turn")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("first"),
            assistant("Hello, world\n\nA resumed answer"),
            user("second\n\nthird, after a failed turn"),
        ]
    );
}

#[test]
fn the_environment_and_the_query_of_a_turn_are_one_user_message() {
    let history = [message(
        "r1",
        Kind::UserQuery(api::message::UserQuery {
            query: "where am I?".to_owned(),
            context: Some(api::InputContext {
                directory: Some(api::input_context::Directory {
                    pwd: "/repo".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
    )];

    let messages = chat_messages("system".to_owned(), &history);

    let [ChatMessage::System { .. }, ChatMessage::User { content }] = messages.as_slice() else {
        panic!("expected the system message and one user message, got {messages:?}");
    };
    let (environment, query) = content.rsplit_once("\n\n").unwrap();
    assert!(
        environment.contains("Working directory: /repo"),
        "{content}"
    );
    assert_eq!(query, "where am I?");
}

#[test]
fn an_input_that_ends_with_a_cut_off_answer_asks_the_model_to_continue_it() {
    let history = [
        message("r1", query("count to ten")),
        message("r1", output("one, two, thr")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("count to ten"),
            assistant("one, two, thr"),
            user(prompt::CUT_OFF_REMINDER),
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
        message("r3", query("thanks")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("list files"),
            assistant("Running ls.\n\nTwo files."),
            user("thanks"),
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
