//! What the agent's approval cards offer offline, and what choosing it does, in a pane whose turns
//! stream from a response stream the test drives.

use std::time::SystemTime;

use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warp_multi_agent_api::Message;
use warp_multi_agent_api::message::tool_call::{ReadFiles, Tool, read_files};
use warp_multi_agent_api::message::{Message as MessageKind, ToolCall};
use warpui::{App, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::accept_menu_items;
use crate::ai::agent::AIAgentActionId;
use crate::ai::agent::conversation::{AIConversation, AIConversationId};
use crate::ai::blocklist::hooks::test_utils::{
    ControllerHarness, controller_harness, create_task_with_messages, done_event,
    let_background_work_settle, root_task_id, settle, shell_tool_call_message, stream_init_event,
};
use crate::ai::blocklist::inline_action::requested_command::{
    RequestedCommandView, RequestedCommandViewAction,
};
use crate::ai::blocklist::{BlocklistAIHistoryModel, RecordingController};
use crate::menu::{Menu, MenuItem, MenuItemFields};
use crate::persistence::model::{AgentConversationData, PersistedAutoexecuteMode};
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
fn stream_turn(
    app: &mut App,
    harness: &ControllerHarness,
    call: impl FnOnce(&str) -> Message,
) -> AIConversationId {
    let (conversation_id, stream) = harness.mock_stream(app);
    let task_id = root_task_id(app, conversation_id);
    let call = call(&task_id);
    stream.update(app, |stream, ctx| {
        stream.emit_response_event_for_test(stream_init_event(), ctx);
        stream.emit_response_event_for_test(create_task_with_messages(&task_id, vec![call]), ctx);
        stream.emit_response_event_for_test(done_event(), ctx);
        stream.emit_after_stream_finished_for_test(ctx);
    });
    conversation_id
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

fn item(label: &str, action: RequestedCommandViewAction) -> MenuItem<RequestedCommandViewAction> {
    MenuItemFields::new(label)
        .with_on_select_action(action)
        .into_item()
}

fn accept_menu_labels() -> Vec<String> {
    accept_menu_items(
        item("Accept", RequestedCommandViewAction::Accept),
        item(
            "Auto-approve",
            RequestedCommandViewAction::AcceptAndAutoExecute,
        ),
    )
    .iter()
    .map(|item| match item {
        MenuItem::Item(fields) => fields.label().to_owned(),
        MenuItem::Separator
        | MenuItem::ItemsRow { .. }
        | MenuItem::Submenu { .. }
        | MenuItem::Header { .. } => "other".to_owned(),
    })
    .collect()
}

#[test]
fn the_accept_menus_leave_out_auto_approve_offline() {
    {
        let _online = override_offline(false);
        assert_eq!(accept_menu_labels(), ["Accept", "Auto-approve"]);
    }
    let _offline = override_offline(true);
    assert_eq!(accept_menu_labels(), ["Accept"]);
}

fn auto_approve_is_on(app: &App, conversation_id: AIConversationId) -> bool {
    app.read(|ctx| {
        BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .expect("the conversation exists")
            .autoexecute_any_action()
    })
}

fn toggle_auto_approve(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) {
    let terminal_id = harness.terminal_id();
    BlocklistAIHistoryModel::handle(&*app).update(app, |history, ctx| {
        history.toggle_autoexecute_override(&conversation_id, terminal_id, ctx);
    });
}

fn start_conversation(
    app: &mut App,
    harness: &ControllerHarness,
    is_autoexecute_override: bool,
) -> AIConversationId {
    let terminal_id = harness.terminal_id();
    BlocklistAIHistoryModel::handle(&*app).update(app, |history, ctx| {
        history.start_new_conversation(terminal_id, is_autoexecute_override, false, false, ctx)
    })
}

#[test]
fn offline_auto_approve_can_be_turned_off_but_not_on() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = start_conversation(&mut app, &harness, false);
        {
            let _online = override_offline(false);
            toggle_auto_approve(&mut app, &harness, conversation_id);
            assert!(auto_approve_is_on(&app, conversation_id));
        }

        let _offline = override_offline(true);
        toggle_auto_approve(&mut app, &harness, conversation_id);
        assert!(!auto_approve_is_on(&app, conversation_id), "it turns off");
        toggle_auto_approve(&mut app, &harness, conversation_id);
        assert!(
            !auto_approve_is_on(&app, conversation_id),
            "it does not turn on"
        );
    });
}

#[test]
fn offline_a_new_conversation_asked_to_auto_approve_starts_without_it() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let online = {
            let _online = override_offline(false);
            start_conversation(&mut app, &harness, true)
        };
        assert!(auto_approve_is_on(&app, online));

        let _offline = override_offline(true);
        let offline = start_conversation(&mut app, &harness, true);
        assert!(!auto_approve_is_on(&app, offline));
    });
}

/// Turns `flag` on for the whole process until dropped, as a build that ships it does. A
/// per-thread override would win over offline mode, which forces the flag off.
struct ShippedFlag(FeatureFlag);

impl ShippedFlag {
    fn on(flag: FeatureFlag) -> Self {
        flag.set_enabled(true);
        Self(flag)
    }
}

impl Drop for ShippedFlag {
    fn drop(&mut self) {
        self.0.set_enabled(false);
    }
}

/// Whether a conversation stored with auto-approve on comes back with it on.
fn restores_with_auto_approve() -> bool {
    let stored = AgentConversationData {
        autoexecute_override: Some(PersistedAutoexecuteMode::RunToCompletion),
        ..Default::default()
    };
    AIConversation::new_restored_synthesizing_on_empty(
        AIConversationId::new(),
        Vec::new(),
        Some(stored),
    )
    .expect("the conversation restores")
    .autoexecute_any_action()
}

#[test]
fn offline_a_restored_conversation_comes_back_without_auto_approve() {
    let _remembered = ShippedFlag::on(FeatureFlag::RememberFastForwardState);
    {
        let _online = override_offline(false);
        assert!(restores_with_auto_approve());
    }

    let _offline = override_offline(true);
    assert!(!restores_with_auto_approve());
}

/// Streams a turn that asks to run `ls` and waits for its card. Returns the conversation, the
/// command's action and the card's view.
async fn command_card(
    app: &mut App,
    harness: &ControllerHarness,
) -> (
    AIConversationId,
    AIAgentActionId,
    ViewHandle<RequestedCommandView>,
) {
    // An accepted command reports to this singleton, which only the app registers.
    app.add_singleton_model(|_| RecordingController::new());
    let conversation_id = stream_turn(app, harness, |task_id| {
        shell_tool_call_message(task_id, "ls")
    });
    let card = |app: &mut App| {
        harness.terminal.read(app, |view, ctx| {
            let block = view.last_ai_block()?;
            let (action_id, command) = block.as_ref(ctx).requested_commands_iter().next()?;
            let blocked = view
                .ai_action_model()
                .as_ref(ctx)
                .get_action_status(action_id)
                .is_some_and(|status| status.is_blocked());
            blocked.then(|| (action_id.clone(), command.view.clone()))
        })
    };
    settle(app, |app| card(app).is_some()).await;
    let (action_id, view) = card(app).expect("the card waits for approval");
    (conversation_id, action_id, view)
}

/// What the items of the Accept menu a command card opens do.
async fn command_card_accept_menu_actions(app: &mut App) -> Vec<String> {
    let harness = controller_harness(app);
    let (_, _, view) = command_card(app, &harness).await;

    view.update(app, |view, ctx| {
        view.handle_action(&RequestedCommandViewAction::ToggleAcceptMenu, ctx)
    });

    let window_id = app.read(|ctx| view.window_id(ctx));
    let menus = app
        .views_of_type::<Menu<RequestedCommandViewAction>>(window_id)
        .unwrap_or_default();
    menus
        .iter()
        .flat_map(|menu| menu.read(app, |menu, _| menu.items()))
        .map(|item| match item {
            MenuItem::Item(fields) => format!("{:?}", fields.on_select_action()),
            MenuItem::Separator
            | MenuItem::ItemsRow { .. }
            | MenuItem::Submenu { .. }
            | MenuItem::Header { .. } => "other".to_owned(),
        })
        .collect()
}

#[test]
fn offline_a_command_cards_accept_menu_holds_accept_alone() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        assert_eq!(
            command_card_accept_menu_actions(&mut app).await,
            ["Some(Accept)"]
        );
    });
}

#[test]
fn online_a_command_cards_accept_menu_also_holds_auto_approve() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        assert_eq!(
            command_card_accept_menu_actions(&mut app).await,
            ["Some(Accept)", "Some(AcceptAndAutoExecute)"]
        );
    });
}

/// Streams a turn that asks to run `ls`, waits for its card, and chooses the Accept menu's
/// auto-approve item on it, as a menu that still held it would. Returns the conversation and
/// whether the command was accepted.
async fn accept_and_auto_approve_a_command(app: &mut App) -> (AIConversationId, bool) {
    let harness = controller_harness(app);
    let (conversation_id, action_id, view) = command_card(app, &harness).await;

    view.update(app, |view, ctx| {
        view.handle_action(&RequestedCommandViewAction::AcceptAndAutoExecute, ctx)
    });

    let accepted = harness.terminal.read(app, |view, ctx| {
        view.ai_action_model()
            .as_ref(ctx)
            .get_action_status(&action_id)
            .is_some_and(|status| !status.is_blocked())
    });
    (conversation_id, accepted)
}

#[test]
fn offline_accept_and_auto_approve_accepts_once_and_leaves_auto_approve_off() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let (conversation_id, accepted) = accept_and_auto_approve_a_command(&mut app).await;
        assert!(accepted);
        assert!(!auto_approve_is_on(&app, conversation_id));
    });
}

#[test]
fn online_accept_and_auto_approve_turns_auto_approve_on() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let (conversation_id, accepted) = accept_and_auto_approve_a_command(&mut app).await;
        assert!(accepted);
        assert!(auto_approve_is_on(&app, conversation_id));
    });
}
