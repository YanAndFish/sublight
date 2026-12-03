use serde_json::{Value, json};

use super::ToolCallAnnouncer;

// Lines as OpenCode 2.4.2 sends them (docs/fork/opencode-acp.md).
fn update(update: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": { "sessionId": "ses_1", "update": update },
    })
    .to_string()
}

fn shell_announced() -> String {
    update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_1", "name": "shell", "title": "shell",
        "kind": "execute", "status": "pending", "locations": [{ "path": "/work" }],
        "rawInput": { "cwd": "/work" },
    }))
}

fn shell_in_progress() -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_1", "status": "in_progress",
        "kind": "execute", "title": "sleep 20 && echo finished",
        "locations": [{ "path": "/work" }],
        "rawInput": { "command": "sleep 20 && echo finished", "cwd": "/work" },
    }))
}

fn shell_completed() -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_1", "status": "completed",
        "locations": [{ "path": "/work" }],
        "content": [{ "type": "content", "content": { "type": "text", "text": "finished\n" } }],
        "rawOutput": { "metadata": { "status": "completed", "truncated": false, "exit": 0 } },
    }))
}

fn edit_announced() -> String {
    update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_2", "name": "edit", "title": "edit",
        "kind": "edit", "status": "pending", "locations": [], "rawInput": {},
    }))
}

fn edit_in_progress() -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_2", "status": "in_progress",
        "kind": "edit", "title": "edit", "locations": [{ "path": "/work/notes.txt" }],
        "rawInput": { "path": "notes.txt", "oldString": "line two", "newString": "line 2" },
    }))
}

fn notes_diff() -> Value {
    json!({
        "type": "diff", "path": "/work/notes.txt",
        "oldText": "line one\nline two\nline three\n", "newText": "line one\nline 2\nline three\n",
    })
}

fn edit_permission_request() -> String {
    json!({
        "jsonrpc": "2.0", "id": 0, "method": "session/request_permission",
        "params": {
            "sessionId": "ses_1",
            "toolCall": {
                "toolCallId": "call_2", "name": "edit", "title": "notes.txt", "kind": "edit",
                "status": "pending", "locations": [{ "path": "/work/notes.txt" }],
                "rawInput": { "path": "notes.txt", "oldString": "line two", "newString": "line 2" },
                "content": [notes_diff()],
            },
            "options": [{ "optionId": "once", "kind": "allow_once", "name": "Allow once" }],
        },
    })
    .to_string()
}

fn edit_completed() -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_2", "status": "completed",
        "locations": [{ "path": "/work/notes.txt" }],
        "content": [
            { "type": "content", "content": { "type": "text", "text": "Edited notes.txt (1 replacement)" } },
            notes_diff(),
        ],
    }))
}

fn write_announced() -> String {
    update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_3", "name": "write", "title": "write",
        "kind": "edit", "status": "pending", "locations": [], "rawInput": {},
    }))
}

fn write_in_progress() -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_3", "status": "in_progress",
        "kind": "edit", "title": "write", "locations": [{ "path": "/work/probe.txt" }],
        "rawInput": { "path": "probe.txt", "content": "hi" },
    }))
}

fn write_finished(status: &str, text: &str) -> String {
    update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_3", "status": status,
        "locations": [{ "path": "/work/probe.txt" }],
        "content": [{ "type": "content", "content": { "type": "text", "text": text } }],
    }))
}

fn turn_end() -> String {
    json!({ "jsonrpc": "2.0", "id": 3, "result": { "stopReason": "end_turn" } }).to_string()
}

fn rewrite_all(announcer: &mut ToolCallAnnouncer, lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| announcer.rewrite(line))
        .collect()
}

fn parsed(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

fn call(line: &str) -> Value {
    parsed(line)["params"]["update"].clone()
}

#[test]
fn a_command_is_announced_once_its_command_is_known() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(
        &mut announcer,
        &[shell_announced(), shell_in_progress(), shell_completed()],
    );

    let [announced, completed] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["sessionUpdate"], "tool_call");
    assert_eq!(announced["title"], "sleep 20 && echo finished");
    assert_eq!(announced["kind"], "execute");
    assert_eq!(announced["status"], "in_progress");
    assert_eq!(
        announced["rawInput"]["command"],
        "sleep 20 && echo finished"
    );
    assert_eq!(*completed, shell_completed());
}

#[test]
fn updates_after_the_announcement_pass_through_unchanged() {
    let mut announcer = ToolCallAnnouncer::default();
    rewrite_all(&mut announcer, &[shell_announced(), shell_in_progress()]);

    // OpenCode repeats the in-progress update.
    assert_eq!(
        announcer.rewrite(&shell_in_progress()),
        [shell_in_progress()]
    );
}

#[test]
fn a_read_is_announced_with_the_path_it_reads() {
    let mut announcer = ToolCallAnnouncer::default();
    let announced = update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_4", "name": "read", "title": "read",
        "kind": "read", "status": "pending", "locations": [], "rawInput": {},
    }));
    let in_progress = update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_4", "status": "in_progress",
        "kind": "read", "title": "read", "locations": [{ "path": "/work/notes.txt" }],
        "rawInput": { "path": "notes.txt" },
    }));

    assert!(announcer.rewrite(&announced).is_empty());
    let lines = announcer.rewrite(&in_progress);

    let [announced] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["sessionUpdate"], "tool_call");
    assert_eq!(announced["kind"], "read");
    assert_eq!(announced["rawInput"]["path"], "notes.txt");
}

#[test]
fn an_edit_is_announced_once_with_the_diff_it_completed_with() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(
        &mut announcer,
        &[edit_announced(), edit_in_progress(), edit_completed()],
    );

    let [announced] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["sessionUpdate"], "tool_call");
    assert_eq!(announced["kind"], "edit");
    assert_eq!(announced["status"], "completed");
    assert!(
        announced["content"]
            .as_array()
            .unwrap()
            .contains(&notes_diff())
    );
}

#[test]
fn an_edit_that_asks_permission_is_announced_with_its_diff_ahead_of_the_request() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(
        &mut announcer,
        &[
            edit_announced(),
            edit_in_progress(),
            edit_permission_request(),
            edit_completed(),
        ],
    );

    let [announced, request, completed] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["sessionUpdate"], "tool_call");
    assert_eq!(announced["status"], "in_progress");
    assert_eq!(announced["content"], json!([notes_diff()]));
    assert_eq!(*request, edit_permission_request());
    assert_eq!(*completed, edit_completed());
}

#[test]
fn a_completed_write_is_announced_as_creating_the_file() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(
        &mut announcer,
        &[
            write_announced(),
            write_in_progress(),
            write_finished("completed", "Created file successfully: probe.txt"),
        ],
    );

    let [announced] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["status"], "completed");
    let diffs: Vec<&Value> = announced["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "diff")
        .collect();
    assert_eq!(
        diffs,
        [&json!({ "type": "diff", "path": "/work/probe.txt", "newText": "hi" })]
    );
}

#[test]
fn a_failed_write_is_announced_without_a_diff() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(
        &mut announcer,
        &[
            write_announced(),
            write_in_progress(),
            write_finished("failed", "permission denied"),
        ],
    );

    let [announced] = lines.as_slice() else {
        panic!("{lines:#?}");
    };
    let announced = call(announced);
    assert_eq!(announced["status"], "failed");
    assert!(
        !announced["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "diff")
    );
}

#[test]
fn a_call_that_never_got_its_input_is_dropped_when_the_turn_ends() {
    let mut announcer = ToolCallAnnouncer::default();

    let lines = rewrite_all(&mut announcer, &[shell_announced(), turn_end()]);

    assert_eq!(lines, [turn_end()]);
    // The id may come back in a later turn, as a new call.
    assert!(announcer.rewrite(&shell_announced()).is_empty());
}

#[test]
fn an_id_whose_call_finished_announces_a_new_call() {
    let mut announcer = ToolCallAnnouncer::default();
    rewrite_all(
        &mut announcer,
        &[
            shell_announced(),
            shell_in_progress(),
            shell_completed(),
            edit_announced(),
            edit_in_progress(),
            edit_completed(),
        ],
    );

    // With no `stopReason` in between, as when the agent answers the prompt with an error.
    assert!(announcer.rewrite(&shell_announced()).is_empty());
    assert!(announcer.rewrite(&edit_announced()).is_empty());
}

#[test]
fn other_lines_pass_through_unchanged() {
    let mut announcer = ToolCallAnnouncer::default();
    let chunk = update(json!({
        "sessionUpdate": "agent_message_chunk", "messageId": "msg_1",
        "content": { "type": "text", "text": "Working" },
    }));
    let finished_on_announcement = update(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_9", "title": "done already",
        "kind": "other", "status": "completed",
    }));

    for line in [
        chunk,
        finished_on_announcement,
        turn_end(),
        "not json".to_owned(),
    ] {
        assert_eq!(announcer.rewrite(&line), [line]);
    }
}
