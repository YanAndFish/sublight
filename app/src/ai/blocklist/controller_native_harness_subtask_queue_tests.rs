//! A prompt queued while the agent's command runs, when that command ends and leaves its subtask
//! open. The harness closes a subtask only when a request reaches it, so a queue that waits for the
//! subtask to close waits forever once nothing is in flight.
//!
//! The client is offline here, which is where the harness answers. Its requests are sent from other
//! threads, which stay online and so reach the scripted server instead of the harness.

use settings::Setting as _;
use warpui::ViewHandle;

use super::*;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::AISettings;
use crate::terminal::TerminalView;

const SECOND: &str = "then run the tests";

fn queue(app: &mut App, conversation_id: AIConversationId, text: &str, origin: QueuedQueryOrigin) {
    app.update(|ctx| {
        QueuedQueryModel::handle(ctx).update(ctx, |queue, ctx| {
            queue.append(
                conversation_id,
                QueuedQuery::new(text.to_owned(), origin),
                ctx,
            )
        })
    });
}

fn queued(app: &App, conversation_id: AIConversationId) -> Vec<String> {
    app.read(|ctx| {
        QueuedQueryModel::as_ref(ctx)
            .queue(conversation_id)
            .iter()
            .map(|row| row.text().to_owned())
            .collect()
    })
}

fn in_full_screen_agent_view(app: &App, monitored: &Monitored) -> bool {
    monitored.harness.terminal.read(app, |view, ctx| {
        let agent_view = view.agent_view_controller().as_ref(ctx);
        !agent_view.is_inline()
            && agent_view.agent_view_state().active_conversation_id()
                == Some(monitored.conversation_id)
    })
}

fn input_text(app: &App, terminal: &ViewHandle<TerminalView>) -> String {
    terminal.read(app, |view, ctx| {
        view.input().as_ref(ctx).buffer_text(ctx).to_owned()
    })
}

/// A monitored command, its subtask waiting on a read, with `PROMPT` queued behind it the way the
/// input queues a prompt typed while the agent controls the command.
async fn prompt_queued_behind_the_command(app: &mut App, setup: Setup) -> Monitored {
    prompt_queued_as(app, setup, QueuedQueryOrigin::LrcAutoQueue).await
}

/// As [`prompt_queued_behind_the_command`], with the row filed as `origin`.
async fn prompt_queued_as(app: &mut App, setup: Setup, origin: QueuedQueryOrigin) -> Monitored {
    let monitored = Monitored::reading_in(app, setup).await;
    assert!(app.read(|ctx| is_lrc_auto_queue_active(
        monitored.terminal_model.lock().block_list().active_block(),
        monitored.conversation_id,
        ctx
    )));
    queue(app, monitored.conversation_id, PROMPT, origin);
    monitored
}

/// A turn that ends with the harness's error card.
fn failed(request_id: &str) -> Vec<ResponseEvent> {
    let card = stream_finished::ChatGptSubscriptionError {
        title: "The endpoint failed".to_owned(),
        message: "It answered with status 500.".to_owned(),
        ..Default::default()
    };
    let finished = StreamFinished {
        reason: Some(stream_finished::Reason::ChatgptSubscriptionError(card)),
        ..Default::default()
    };
    vec![
        init(request_id),
        ResponseEvent {
            r#type: Some(response_event::Type::Finished(finished)),
        },
    ]
}

async fn stop_twice(app: &mut App, monitored: &Monitored) {
    monitored.stop(app);
    monitored.result_of(app, READ).await;
    monitored.stop(app);
    let_requests_arrive(app).await;
}

/// The queued prompt went out as the request at `index` and as the only one, recorded under the
/// root for the main agent. Closing the subtask on it ends the turn with nothing queued.
async fn assert_the_prompt_goes_out_and_closes_the_subtask(
    app: &mut App,
    monitored: &Monitored,
    index: usize,
) {
    let conversation_id = monitored.conversation_id;
    let_requests_arrive(app).await;
    assert_eq!(queued(app, conversation_id), Vec::<String>::new());
    let prompt = monitored.server.request(app, index).await;
    assert_eq!(sent_inputs(&prompt), [format!("user_query:{PROMPT}")]);
    assert_eq!(sent_agents(&prompt), ["primary"]);
    assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
    assert_eq!(task_of_prompt(app, conversation_id), Some(task_id(ROOT)));

    monitored.server.answer(closing_answer_to_the_prompt(
        "req-queued",
        CloseOrder::SubagentResultFirst,
        vec![output("It stopped.")],
    ));
    until_status(app, conversation_id, ConversationStatus::Success).await;
    let_requests_arrive(app).await;
    assert_eq!(monitored.server.request_count(), index + 1);
    assert!(with_conversation(app, conversation_id, |conversation| {
        !conversation.has_active_subagent()
    }));
}

async fn assert_nothing_goes_out(app: &mut App, monitored: &Monitored, sent: usize) {
    let_requests_arrive(app).await;
    assert_eq!(
        monitored.server.inputs_from(sent),
        Vec::<Vec<String>>::new()
    );
    assert_eq!(queued(app, monitored.conversation_id), [PROMPT]);
}

#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_after_two_stops() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        stop_twice(&mut app, &monitored).await;
        assert_nothing_goes_out(&mut app, &monitored, 2).await;

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
    });
}

#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_after_two_stops_in_the_agent_view() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(
            &mut app,
            Setup {
                full_screen_agent_view: true,
                ..Setup::default()
            },
        )
        .await;
        stop_twice(&mut app, &monitored).await;
        assert_nothing_goes_out(&mut app, &monitored, 2).await;

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
        assert_eq!(input_text(&app, &monitored.harness.terminal), "");
    });
}

/// The command's end closes the inline view, and a conversation runs only in an agent view, so the
/// prompt opens the full-screen one.
#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_in_the_inline_view() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        enter_the_inline_view(&mut app, &monitored);

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
        assert!(in_full_screen_agent_view(&app, &monitored));
    });
}

#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_after_two_stops_in_the_inline_view() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        enter_the_inline_view(&mut app, &monitored);
        stop_twice(&mut app, &monitored).await;
        assert!(in_inline_agent_view(&app, &monitored));
        assert_nothing_goes_out(&mut app, &monitored, 2).await;

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
        assert!(in_full_screen_agent_view(&app, &monitored));
    });
}

/// Leaving the agent view stops the conversation and keeps its queue for the user's return.
#[test]
fn a_queued_prompt_stays_when_the_command_ends_after_the_user_left_the_agent_view() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        enter_the_inline_view(&mut app, &monitored);
        monitored.harness.terminal.update(&mut app, |view, ctx| {
            view.agent_view_controller()
                .update(ctx, |controller, ctx| controller.exit_agent_view(ctx))
        });
        monitored.result_of(&mut app, READ).await;

        monitored.finish_command(&mut app);

        assert_nothing_goes_out(&mut app, &monitored, 2).await;
        assert!(!in_full_screen_agent_view(&app, &monitored));
    });
}

/// The subagent answered without another call, so nothing waited on the command when it ended.
#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_with_no_call_waiting_on_it() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = Monitored::start(&mut app, Setup::default(), |_| {
            output("It listens on port 3000.")
        })
        .await;
        until_status(
            &mut app,
            monitored.conversation_id,
            ConversationStatus::Success,
        )
        .await;
        queue(
            &mut app,
            monitored.conversation_id,
            PROMPT,
            QueuedQueryOrigin::LrcAutoQueue,
        );

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
    });
}

/// The monitoring turn failed while the command ran on, and the command then ended.
#[test]
fn a_queued_prompt_goes_out_when_the_command_ends_after_the_monitoring_turn_failed() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = Monitored::start(&mut app, Setup::default(), |command_id| {
            zero_delay_read_call(READ, command_id)
        })
        .await;
        monitored.server.request(&mut app, 2).await;
        queue(
            &mut app,
            monitored.conversation_id,
            PROMPT,
            QueuedQueryOrigin::LrcAutoQueue,
        );
        monitored.server.answer(failed("req-failed"));
        until_status(
            &mut app,
            monitored.conversation_id,
            ConversationStatus::Error,
        )
        .await;
        assert_nothing_goes_out(&mut app, &monitored, 3).await;

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 3).await;
    });
}

/// After one Stop the command's end resumes the conversation. The prompt waits for that request,
/// which closes the subtask, and goes out after it.
#[test]
fn a_queued_prompt_waits_for_the_resume_when_the_command_ends_after_one_stop() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        monitored.stop(&mut app);
        monitored.result_of(&mut app, READ).await;

        assert_the_prompt_follows_the_resume(&mut app, &monitored).await;
    });
}

/// The command ends while the user holds control of it.
#[test]
fn a_queued_prompt_waits_for_the_resume_when_the_command_ends_under_the_users_control() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;

        assert_the_prompt_follows_the_resume(&mut app, &monitored).await;
    });
}

async fn assert_the_prompt_follows_the_resume(app: &mut App, monitored: &Monitored) {
    monitored.finish_command(app);

    let resume = monitored.server.request(app, 2).await;
    assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
    assert_nothing_goes_out(app, monitored, 3).await;

    monitored.server.answer(answer_in(
        "req-resumed",
        vec![],
        vec![subagent_result(SUBAGENT_CALL), output("It stopped.")],
    ));
    let prompt = monitored.server.request(app, 3).await;
    assert_eq!(sent_inputs(&prompt), [format!("user_query:{PROMPT}")]);
    assert_eq!(sent_task_ids(&prompt), [ROOT]);
    let_requests_arrive(app).await;
    assert_eq!(monitored.server.request_count(), 4);
    assert_eq!(queued(app, monitored.conversation_id), Vec::<String>::new());
}

/// Under the agent's control the finished read tells the harness the command ended, so the prompt
/// does not cut in before that request.
#[test]
fn a_queued_prompt_waits_for_the_read_that_reports_the_command_ended() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;

        monitored.finish_command(&mut app);

        let finished = monitored.server.request(&mut app, 2).await;
        assert_eq!(
            sent_inputs(&finished),
            [format!("tool_result:{READ}:finished")]
        );
        assert_nothing_goes_out(&mut app, &monitored, 3).await;
    });
}

/// A prompt filed with `/queue` waits for the agent's turn to end, and the turn ends with the
/// command when nothing is left that could close the subtask.
#[test]
fn a_prompt_filed_with_queue_goes_out_when_the_command_ends_in_the_inline_view() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_as(
            &mut app,
            Setup::default(),
            QueuedQueryOrigin::QueueSlashCommand,
        )
        .await;
        enter_the_inline_view(&mut app, &monitored);

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
        assert!(in_full_screen_agent_view(&app, &monitored));
    });
}

#[test]
fn a_prompt_filed_with_queue_goes_out_when_the_command_ends_after_two_stops() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_as(
            &mut app,
            Setup {
                full_screen_agent_view: true,
                ..Setup::default()
            },
            QueuedQueryOrigin::QueueSlashCommand,
        )
        .await;
        stop_twice(&mut app, &monitored).await;

        monitored.finish_command(&mut app);

        assert_the_prompt_goes_out_and_closes_the_subtask(&mut app, &monitored, 2).await;
    });
}

/// The harness writes a prompt into the conversation when it answers it. Two prompts sent back to
/// back would leave the first out: its request is cancelled before the harness sees it.
async fn assert_both_prompts_reach_the_model(
    app: &mut App,
    monitored: &Monitored,
    index: usize,
    answer_to_the_first: Vec<ResponseEvent>,
) {
    let_requests_arrive(app).await;
    assert_eq!(
        monitored.server.inputs_from(index),
        [[format!("user_query:{PROMPT}")]]
    );
    assert_eq!(queued(app, monitored.conversation_id), [SECOND]);

    monitored.server.answer(answer_to_the_first);

    let second = monitored.server.request(app, index + 1).await;
    assert_eq!(sent_inputs(&second), [format!("user_query:{SECOND}")]);
    let history = lines(&sent_task(&second, ROOT));
    assert!(
        history.contains(&format!("user_query:{PROMPT}")),
        "{history:?}"
    );
    assert_eq!(queued(app, monitored.conversation_id), Vec::<String>::new());
}

#[test]
fn two_queued_prompts_both_reach_the_model_when_the_command_ends_after_two_stops() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        queue(
            &mut app,
            monitored.conversation_id,
            SECOND,
            QueuedQueryOrigin::LrcAutoQueue,
        );
        stop_twice(&mut app, &monitored).await;

        monitored.finish_command(&mut app);

        assert_both_prompts_reach_the_model(
            &mut app,
            &monitored,
            2,
            closing_answer_to_the_prompt(
                "req-first",
                CloseOrder::SubagentResultFirst,
                vec![output("It stopped.")],
            ),
        )
        .await;
    });
}

#[test]
fn two_queued_prompts_both_reach_the_model_once_the_subtask_closes() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _offline = override_offline(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        queue(
            &mut app,
            monitored.conversation_id,
            SECOND,
            QueuedQueryOrigin::LrcAutoQueue,
        );
        monitored.finish_command(&mut app);
        monitored.server.request(&mut app, 2).await;

        monitored.server.answer(closing_answer(&monitored));

        assert_both_prompts_reach_the_model(
            &mut app,
            &monitored,
            3,
            answer_in(
                "req-first",
                vec![],
                vec![user_query(PROMPT), output("It stopped.")],
            ),
        )
        .await;
    });
}

/// Online the service decides when the subtask ends, so the client keeps waiting for it.
#[test]
fn online_a_queued_prompt_still_waits_for_the_subtask_after_two_stops() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        stop_twice(&mut app, &monitored).await;

        monitored.finish_command(&mut app);

        assert_nothing_goes_out(&mut app, &monitored, 2).await;
    });
}

/// The external agent answers the conversation, so its queue is not the harness's to release.
#[test]
fn a_queued_prompt_of_an_external_agents_conversation_still_waits_after_two_stops() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let monitored = prompt_queued_behind_the_command(&mut app, Setup::default()).await;
        let _offline = override_offline(true);
        stop_twice(&mut app, &monitored).await;
        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .agent_engine
                .set_value(AgentEngine::ExternalAgent, ctx)
                .expect("the setting is written")
        });

        monitored.finish_command(&mut app);

        assert_nothing_goes_out(&mut app, &monitored, 2).await;
    });
}
