use std::collections::HashMap;

use api::message::Message as Kind;
use api::message::tool_call_result::Result as Outcome;
use prost::Message as _;
use serde_json::json;
use warp_multi_agent_api as api;

use super::{chat_messages, rejected_round};
use crate::chat_completions::wire::{ChatMessage, Reasoning, ReasoningField, ToolCall};
use crate::server_data::{ModelCall, ServerData};
use crate::{prompt, tools};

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
        content: content.to_owned().into(),
    }
}

fn assistant(content: &str) -> ChatMessage {
    ChatMessage::assistant(content.to_owned())
}

/// A call the harness stored: `protocol_id` is the client's id, `model_id` the model's.
fn call(request_id: &str, protocol_id: &str, model_id: &str, path: &str) -> api::Message {
    let mut message = message(
        request_id,
        Kind::ToolCall(api::message::ToolCall {
            tool_call_id: protocol_id.to_owned(),
            tool: Some(api::message::tool_call::Tool::ReadFiles(
                api::message::tool_call::ReadFiles {
                    files: vec![api::message::tool_call::read_files::File {
                        name: path.to_owned(),
                        line_ranges: Vec::new(),
                    }],
                },
            )),
        }),
    );
    message.server_message_data = ServerData {
        model_call: Some(ModelCall {
            id: model_id.to_owned(),
            name: "read_files".to_owned(),
            arguments: arguments(path),
        }),
        ..Default::default()
    }
    .encode();
    message
}

fn arguments(path: &str) -> String {
    format!(r#"{{"files": [{{"path": "{path}"}}]}}"#)
}

fn result(request_id: &str, protocol_id: &str, outcome: Outcome) -> api::Message {
    message(
        request_id,
        Kind::ToolCallResult(api::message::ToolCallResult {
            tool_call_id: protocol_id.to_owned(),
            context: None,
            result: Some(outcome),
        }),
    )
}

fn file_read(path: &str, content: &str) -> Outcome {
    Outcome::ReadFiles(api::ReadFilesResult {
        result: Some(api::read_files_result::Result::TextFilesSuccess(
            api::read_files_result::TextFilesSuccess {
                files: vec![api::FileContent {
                    file_path: path.to_owned(),
                    content: content.to_owned(),
                    line_range: None,
                }],
                failed_reads: Vec::new(),
            },
        )),
    })
}

fn reasoning(request_id: &str, field: &str, text: &str) -> api::Message {
    let mut message = message(
        request_id,
        Kind::AgentReasoning(api::message::AgentReasoning {
            reasoning: text.to_owned(),
            finished_duration: None,
        }),
    );
    message.server_message_data = json!({ "reasoning_field": field }).to_string();
    message
}

fn with_calls(content: &str, calls: &[(&str, &str)]) -> ChatMessage {
    ChatMessage::Assistant {
        content: content.to_owned(),
        reasoning: None,
        tool_calls: calls
            .iter()
            .map(|(model_id, path)| ToolCall {
                id: (*model_id).to_owned(),
                name: "read_files".to_owned(),
                arguments: arguments(path),
            })
            .collect(),
    }
}

fn tool(model_id: &str, content: &str) -> ChatMessage {
    ChatMessage::Tool {
        tool_call_id: model_id.to_owned(),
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
        message("r1", output("Hello.")),
        message("r1", output("Here it is.")),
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
            assistant("Hello.\n\nHere it is.\n\nA resumed answer"),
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

    let sent = serde_json::to_value(chat_messages("system".to_owned(), &history)).unwrap();

    let [system, user] = sent.as_array().unwrap().as_slice() else {
        panic!("expected the system message and one user message, got {sent}");
    };
    assert_eq!(
        (&system["role"], &user["role"]),
        (&json!("system"), &json!("user"))
    );
    let content = user["content"].as_str().unwrap();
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

#[test]
fn each_call_gets_one_tool_message_after_its_round_in_call_order() {
    let history = [
        message("r1", query("read both")),
        message("r1", output("Let me look.")),
        call("r1", "p-a", "call_a", "/repo/a.rs"),
        call("r1", "p-b", "call_b", "/repo/b.rs"),
        result("r2", "p-b", file_read("/repo/b.rs", "fn b() {}\n")),
        result("r2", "p-a", file_read("/repo/a.rs", "fn a() {}\n")),
        message("r2", output("Both read.")),
        message("r3", query("thanks")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("read both"),
            with_calls(
                "Let me look.",
                &[("call_a", "/repo/a.rs"), ("call_b", "/repo/b.rs")]
            ),
            tool("call_a", "File: /repo/a.rs\n1|fn a() {}"),
            tool("call_b", "File: /repo/b.rs\n1|fn b() {}"),
            assistant("Both read."),
            user("thanks"),
        ]
    );
}

/// The first bytes of a PNG file, which are `iVBORw0KGgo=` in base64.
const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn binary_read(path: &str, data: &[u8]) -> Outcome {
    Outcome::ReadFiles(api::ReadFilesResult {
        result: Some(api::read_files_result::Result::AnyFilesSuccess(
            api::read_files_result::AnyFilesSuccess {
                files: vec![api::AnyFileContent {
                    content: Some(api::any_file_content::Content::BinaryContent(
                        api::BinaryFileContent {
                            file_path: path.to_owned(),
                            data: data.to_vec(),
                        },
                    )),
                }],
                failed_reads: Vec::new(),
            },
        )),
    })
}

#[test]
fn images_a_round_reads_follow_all_its_tool_messages_in_one_user_message() {
    let history = [
        message("r1", query("what do these hold?")),
        message("r1", output("Let me look.")),
        call("r1", "p-a", "call_a", "/repo/logo.png"),
        call("r1", "p-b", "call_b", "/repo/b.rs"),
        result("r2", "p-b", file_read("/repo/b.rs", "fn b() {}\n")),
        result("r2", "p-a", binary_read("/repo/logo.png", &PNG)),
        message("r2", output("A logo and a function.")),
        message("r3", query("thanks")),
    ];

    let sent = serde_json::to_value(chat_messages("system".to_owned(), &history)).unwrap();

    let calls_at = 2;
    assert_eq!(sent[calls_at]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(
        sent.as_array().unwrap()[calls_at + 1..],
        [
            json!({
                "role": "tool",
                "tool_call_id": "call_a",
                "content": "File: /repo/logo.png\nPNG image, 8 bytes. The image is shown in the \
                            message after the results."
            }),
            json!({ "role": "tool", "tool_call_id": "call_b", "content": "File: /repo/b.rs\n1|fn b() {}" }),
            json!({
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": "[The images that read_files returned, each after its path.]\n\n\
                                 File: /repo/logo.png"
                    },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } },
                ]
            }),
            json!({ "role": "assistant", "content": "A logo and a function." }),
            json!({ "role": "user", "content": "thanks" }),
        ]
    );
    let just_read =
        serde_json::to_value(chat_messages("system".to_owned(), &history[..6])).unwrap();
    assert_eq!(
        just_read.as_array().unwrap()[..],
        sent.as_array().unwrap()[..calls_at + 4],
        "the request that brings the results ends with the images"
    );
}

#[test]
fn a_call_without_a_result_reads_as_cancelled_and_a_stray_result_is_left_out() {
    let history = [
        message("r1", query("read it")),
        call("r1", "p-a", "call_a", "/repo/a.rs"),
        result("r2", "p-unknown", file_read("/repo/z.rs", "zzz")),
        message("r2", query("never mind")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("read it"),
            with_calls("", &[("call_a", "/repo/a.rs")]),
            tool("call_a", tools::CANCELLED),
            user("never mind"),
        ]
    );
}

#[test]
fn a_call_with_two_results_reads_the_first() {
    let history = [
        message("r1", query("read it")),
        call("r1", "p-a", "call_a", "/repo/a.rs"),
        result("r2", "p-a", Outcome::Cancel(())),
        message("r2", query("go on")),
        result("r3", "p-a", file_read("/repo/a.rs", "late")),
    ];

    let messages = chat_messages("system".to_owned(), &history);

    assert_eq!(messages[3], tool("call_a", tools::CANCELLED));
    assert_eq!(messages.len(), 5, "{messages:?}");
}

#[test]
fn consecutive_rounds_keep_their_calls_apart() {
    let history = [
        message("r1", query("read a, then b")),
        call("r1", "p-a", "call_1", "/repo/a.rs"),
        result("r2", "p-a", file_read("/repo/a.rs", "a")),
        call("r2", "p-b", "call_1", "/repo/b.rs"),
        result("r3", "p-b", file_read("/repo/b.rs", "b")),
    ];

    assert_eq!(
        chat_messages("system".to_owned(), &history),
        [
            system(),
            user("read a, then b"),
            with_calls("", &[("call_1", "/repo/a.rs")]),
            tool("call_1", "File: /repo/a.rs\n1|a"),
            with_calls("", &[("call_1", "/repo/b.rs")]),
            tool("call_1", "File: /repo/b.rs\n1|b"),
        ],
        "an input that ends with results asks for no continuation"
    );
}

#[test]
fn text_of_a_cut_off_answer_joins_the_calls_of_its_retry() {
    let history = [
        message("r1", query("read it")),
        message("r1", output("I will")),
        message("r2", output("read it now.")),
        call("r2", "p-a", "call_a", "/repo/a.rs"),
    ];

    let messages = chat_messages("system".to_owned(), &history);

    assert_eq!(
        messages[2],
        with_calls("I will\n\nread it now.", &[("call_a", "/repo/a.rs")])
    );
}

#[test]
fn reasoning_goes_back_with_calls_under_its_field_and_not_with_plain_answers() {
    let history = [
        message("r1", query("read it")),
        reasoning("r1", "reasoning", "I need the file."),
        message("r1", output("Reading.")),
        call("r1", "p-a", "call_a", "/repo/a.rs"),
        result("r2", "p-a", file_read("/repo/a.rs", "a")),
        reasoning("r2", "reasoning", "That answers it."),
        message("r2", output("It holds a.")),
        message("r3", query("thanks")),
    ];

    let messages = chat_messages("system".to_owned(), &history);

    assert_eq!(
        messages[2],
        ChatMessage::Assistant {
            content: "Reading.".to_owned(),
            reasoning: Some(Reasoning {
                field: ReasoningField::Reasoning,
                text: "I need the file.".to_owned(),
            }),
            tool_calls: vec![ToolCall {
                id: "call_a".to_owned(),
                name: "read_files".to_owned(),
                arguments: arguments("/repo/a.rs"),
            }],
        }
    );
    let sent = serde_json::to_value(&messages).unwrap();
    assert_eq!(sent[2]["reasoning"], "I need the file.");
    assert_eq!(
        sent[4],
        json!({ "role": "assistant", "content": "It holds a." }),
        "a plain answer carries no reasoning"
    );
    assert_eq!(sent[3]["role"], "tool");
    assert_eq!(sent[3]["tool_call_id"], "call_a");
}

#[test]
fn a_rejected_round_echoes_the_calls_and_answers_each_with_its_error() {
    let calls = [
        ModelCall {
            id: "call_a".to_owned(),
            name: "read_files".to_owned(),
            arguments: r#"{"files": [{"path": "/a"#.to_owned(),
        },
        ModelCall {
            id: "call_b".to_owned(),
            name: "read_files".to_owned(),
            arguments: arguments("/b"),
        },
    ];

    let messages = rejected_round(
        "Let me look.".to_owned(),
        None,
        &calls,
        vec!["bad json".to_owned(), "not run".to_owned()],
    );

    let sent = serde_json::to_value(&messages).unwrap();
    assert_eq!(
        sent,
        json!([
            {
                "role": "assistant",
                "content": "Let me look.",
                "tool_calls": [
                    { "id": "call_a", "type": "function",
                      "function": { "name": "read_files", "arguments": "{}" } },
                    { "id": "call_b", "type": "function",
                      "function": { "name": "read_files", "arguments": arguments("/b") } },
                ]
            },
            { "role": "tool", "tool_call_id": "call_a", "content": "bad json" },
            { "role": "tool", "tool_call_id": "call_b", "content": "not run" },
        ])
    );
}

#[test]
fn a_rejected_call_with_a_name_strict_endpoints_refuse_goes_back_under_a_placeholder() {
    let long = "a".repeat(65);
    let names = [
        ("", "invalid_tool_name"),
        ("functions.read_files", "invalid_tool_name"),
        ("multi_tool_use.parallel", "invalid_tool_name"),
        (long.as_str(), "invalid_tool_name"),
        ("write-files_2", "write-files_2"),
    ];
    let calls: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, (name, _))| ModelCall {
            id: format!("call_{index}"),
            name: (*name).to_owned(),
            arguments: "{}".to_owned(),
        })
        .collect();
    let errors = vec!["no such tool".to_owned(); calls.len()];

    let messages = rejected_round(String::new(), None, &calls, errors);

    let ChatMessage::Assistant { tool_calls, .. } = &messages[0] else {
        panic!("the round opens with its assistant message, got {messages:?}");
    };
    let sent: Vec<_> = tool_calls.iter().map(|call| call.name.as_str()).collect();
    let expected: Vec<_> = names.iter().map(|(_, sent)| *sent).collect();
    assert_eq!(sent, expected);
}

#[test]
fn an_assistant_message_with_calls_and_no_text_sends_null_content() {
    let history = [
        message("r1", query("read it")),
        call("r1", "p-a", "call_a", "/repo/a.rs"),
        result("r2", "p-a", file_read("/repo/a.rs", "a")),
    ];

    let sent = serde_json::to_value(chat_messages("system".to_owned(), &history)).unwrap();

    assert_eq!(sent[2]["content"], serde_json::Value::Null);
    assert_eq!(sent[2]["tool_calls"][0]["id"], "call_a");
    assert_eq!(
        serde_json::to_value(assistant("")).unwrap()["content"],
        "",
        "an assistant message without calls keeps its text"
    );
}
