use std::collections::HashMap;

use warp_multi_agent_api as api;

use super::{
    PromptValues, environment_message, ignored_context, query_message, render, system_prompt,
};

const KNOWN_SLOTS: [&str; 2] = ["{{product_name}}", "{{model_name}}"];

#[test]
fn the_system_prompt_fills_every_known_slot() {
    let prompt = system_prompt(&PromptValues {
        product_name: "Acme Term",
        model_name: "qwen3-coder",
    });

    assert!(prompt.contains("Acme Term"));
    assert!(prompt.contains("qwen3-coder"));
    for slot in KNOWN_SLOTS {
        assert!(!prompt.contains(slot), "{slot} left unfilled");
    }
    assert!(prompt.contains("{{secret_name}}"));
}

#[test]
fn an_empty_model_name_drops_only_the_model_section() {
    let values = PromptValues {
        product_name: "Acme Term",
        model_name: "qwen3-coder",
    };
    let with_model = system_prompt(&values);
    let without_model = system_prompt(&PromptValues {
        model_name: "",
        ..values
    });

    let headings = |prompt: &str| prompt.lines().filter(|line| line.starts_with('#')).count();
    assert_eq!(headings(&without_model), headings(&with_model) - 1);
    assert!(!without_model.contains("qwen3-coder"));
    assert!(without_model.contains("Acme Term"));
    assert!(without_model.contains("{{secret_name}}"));
    for slot in KNOWN_SLOTS {
        assert!(!without_model.contains(slot), "{slot} left unfilled");
    }
}

#[test]
fn sections_are_split_at_headings() {
    let template = "Intro {{a}}.\n\n# One\nUses {{b}} and {{a}}.\n\n# Two\nPlain.\n";
    let values = HashMap::from([("a", "A"), ("b", "")]);

    let rendered = render(template, |slot| values.get(slot).copied());

    assert_eq!(rendered, "Intro A.\n\n# Two\nPlain.");
}

#[test]
fn unknown_slots_stay_as_written() {
    let template = "Write {{secret_name}}, as in {{ FOO_API_KEY }}, for {{a}}.";
    let values = HashMap::from([("a", "A")]);

    let rendered = render(template, |slot| values.get(slot).copied());

    assert_eq!(
        rendered,
        "Write {{secret_name}}, as in {{ FOO_API_KEY }}, for A."
    );
}

#[test]
fn unclosed_braces_are_left_alone() {
    assert_eq!(render("keep {{ this", |_| None), "keep {{ this");
}

#[test]
fn the_environment_comes_from_the_stored_context() {
    let context = api::InputContext {
        directory: Some(api::input_context::Directory {
            pwd: "/work".to_owned(),
            home: String::new(),
            pwd_file_symbols_indexed: true,
        }),
        shell: Some(api::input_context::Shell {
            name: "fish".to_owned(),
            version: String::new(),
        }),
        current_time: Some(prost_types::Timestamp {
            seconds: 86_400,
            nanos: 0,
        }),
        ..Default::default()
    };

    assert_eq!(
        environment_message(&context).unwrap(),
        "Context about my environment, in case it is useful:\n\
         <environment>\n\
         Working directory: /work\n\
         Shell: fish\n\
         Current time: 1970-01-02T00:00:00Z\n\
         </environment>\n\
         \n\
         <system-reminder>Only bring up this environment context when it is directly relevant \
         to what I ask.</system-reminder>"
    );
    assert_eq!(environment_message(&api::InputContext::default()), None);
}

fn command(command: &str, output: &str, exit_code: i32) -> api::ExecutedShellCommand {
    api::ExecutedShellCommand {
        command: command.to_owned(),
        output: output.to_owned(),
        exit_code,
        ..Default::default()
    }
}

fn block_attachment(block: api::ExecutedShellCommand) -> api::Attachment {
    api::Attachment {
        value: Some(api::attachment::Value::ExecutedShellCommand(block)),
    }
}

#[test]
fn the_query_carries_attached_blocks_and_selected_text() {
    #[allow(deprecated)]
    let context = api::InputContext {
        executed_shell_commands: vec![command("cargo test", "1 failed", 101)],
        selected_text: vec![api::input_context::SelectedText {
            text: "fn main() {}".to_owned(),
        }],
        ..Default::default()
    };
    let query = api::message::UserQuery {
        query: "why does <block:b2> differ from <block:b1>?".to_owned(),
        context: Some(context),
        referenced_attachments: HashMap::from([
            (
                "<block:b2>".to_owned(),
                block_attachment(command("ls", "b", 0)),
            ),
            (
                "<block:b1>".to_owned(),
                block_attachment(command("pwd", "a", 0)),
            ),
        ]),
        ..Default::default()
    };

    assert_eq!(
        query_message(&query),
        "why does <block:b2> differ from <block:b1>?\n\n\
         <attached_command>\nCommand: cargo test\nExit code: 101\nOutput:\n1 failed\n</attached_command>\n\n\
         <attached_command reference=\"<block:b1>\">\nCommand: pwd\nExit code: 0\nOutput:\na\n</attached_command>\n\n\
         <attached_command reference=\"<block:b2>\">\nCommand: ls\nExit code: 0\nOutput:\nb\n</attached_command>\n\n\
         <selected_text>\nfn main() {}\n</selected_text>"
    );
}

#[test]
fn a_block_both_attached_and_referenced_is_sent_once_under_its_reference() {
    let block = api::ExecutedShellCommand {
        command_id: "b1".to_owned(),
        ..command("cargo test", "1 failed", 101)
    };
    #[allow(deprecated)]
    let context = api::InputContext {
        executed_shell_commands: vec![block.clone(), command("ls", "a", 0)],
        ..Default::default()
    };
    let query = api::message::UserQuery {
        query: "why <block:b1>?".to_owned(),
        context: Some(context),
        referenced_attachments: HashMap::from([(
            "<block:b1>".to_owned(),
            block_attachment(block),
        )]),
        ..Default::default()
    };

    assert_eq!(
        query_message(&query),
        "why <block:b1>?\n\n\
         <attached_command>\nCommand: ls\nExit code: 0\nOutput:\na\n</attached_command>\n\n\
         <attached_command reference=\"<block:b1>\">\nCommand: cargo test\nExit code: 101\nOutput:\n1 failed\n</attached_command>"
    );
}

#[test]
fn context_the_model_input_leaves_out_is_named() {
    let query = api::message::UserQuery {
        context: Some(api::InputContext {
            images: vec![api::input_context::Image::default()],
            git: Some(Default::default()),
            ..Default::default()
        }),
        referenced_attachments: HashMap::from([
            (
                "<plan:1>".to_owned(),
                api::Attachment {
                    value: Some(api::attachment::Value::PlainText("x".to_owned())),
                },
            ),
            (
                "<block:1>".to_owned(),
                block_attachment(command("ls", "", 0)),
            ),
        ]),
        ..Default::default()
    };

    assert_eq!(
        ignored_context(&query),
        ["git", "images", "plain_text_attachment"]
    );
}
