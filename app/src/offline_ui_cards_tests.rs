//! What the agent's approval cards offer offline, and what choosing it does, in a pane whose turns
//! stream from a response stream the test drives.

use std::time::SystemTime;

use warp_core::offline::override_offline;
use warp_multi_agent_api::Message;
use warp_multi_agent_api::message::tool_call::{ReadFiles, Tool, read_files};
use warp_multi_agent_api::message::{Message as MessageKind, ToolCall};
use warpui::{App, SingletonEntity as _};

use crate::ai::blocklist::hooks::test_utils::{
    ControllerHarness, controller_harness, create_task_with_messages, done_event,
    let_background_work_settle, root_task_id, settle, stream_init_event,
};
use crate::settings::AISettings;

/// A call that reads `path`.
fn read_call(task_id: &str, path: &str) -> Message {
    Message {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.to_owned(),
        request_id: "request".to_owned(),
        timestamp: Some(prost_types::Timestamp::from(SystemTime::now())),
        message: Some(MessageKind::ToolCall(ToolCall {
            tool_call_id: "call_read".to_owned(),
            tool: Some(Tool::ReadFiles(ReadFiles {
                files: vec![read_files::File {
                    name: path.to_owned(),
                    line_ranges: Vec::new(),
                }],
            })),
        })),
        ..Default::default()
    }
}

/// Streams a turn whose only message is `call` into a new conversation in the pane.
fn stream_turn(app: &mut App, harness: &ControllerHarness, call: impl FnOnce(&str) -> Message) {
    let (conversation_id, stream) = harness.mock_stream(app);
    let task_id = root_task_id(app, conversation_id);
    let call = call(&task_id);
    stream.update(app, |stream, ctx| {
        stream.emit_response_event_for_test(stream_init_event(), ctx);
        stream.emit_response_event_for_test(create_task_with_messages(&task_id, vec![call]), ctx);
        stream.emit_response_event_for_test(done_event(), ctx);
        stream.emit_after_stream_finished_for_test(ctx);
    });
}

/// Whether the one-time "Always allow file access for coding tasks" checkbox is still to be shown.
/// A card that shows it uses it up.
fn file_access_checkbox_unused(app: &App) -> bool {
    app.read(|ctx| *AISettings::as_ref(ctx).should_show_agent_mode_autoread_files_speedbump)
}

#[test]
fn the_read_card_offers_no_always_allow_checkbox_offline() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let harness = controller_harness(&mut app);
        assert!(file_access_checkbox_unused(&app));

        stream_turn(&mut app, &harness, |task_id| {
            read_call(task_id, "/sublight-no-such-directory/file.txt")
        });
        settle(&mut app, |app| {
            harness
                .terminal
                .read(app, |view, _| view.last_ai_block().is_some())
        })
        .await;
        let_background_work_settle(&mut app).await;

        assert!(file_access_checkbox_unused(&app));
    });
}

#[test]
fn online_the_read_card_offers_the_always_allow_checkbox_once() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let harness = controller_harness(&mut app);
        assert!(file_access_checkbox_unused(&app));

        stream_turn(&mut app, &harness, |task_id| {
            read_call(task_id, "/sublight-no-such-directory/file.txt")
        });

        settle(&mut app, |app| !file_access_checkbox_unused(app)).await;
    });
}
