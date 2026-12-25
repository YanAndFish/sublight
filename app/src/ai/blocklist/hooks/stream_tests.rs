use std::sync::Arc;

use ai::hooks::test_util::{test_binding, test_source_id};
use ai::hooks::{HookBoundary, HookPayload};
use prost_types::FieldMask;
use warp_multi_agent_api::client_action::{
    AddMessagesToTask, AppendToMessageContent, BeginTransaction, CommitTransaction, CreateTask,
    RollbackTransaction, StartNewConversation, UpdateTaskDescription, UpdateTaskMessage,
};
use warp_multi_agent_api::message::tool_call::{Server, Tool};
use warp_multi_agent_api::message::{AgentOutput, AgentReasoning, ToolCall};
use warp_multi_agent_api::response_event;
use warpui::App;

use super::*;
use crate::ai::agent::CancellationReason;
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::blocklist::hooks::test_utils::{
    controller_harness, create_task_with_messages, done_event, hook_test_app,
    let_background_work_settle, root_task_id, settle, stream_init_event, text_message,
};
use crate::server::server_api::AIApiError;

fn stream_id() -> ResponseStreamId {
    ResponseStreamId::new_for_test()
}

fn text(id: &str, update: TextUpdate) -> StreamObservation {
    StreamObservation::Text {
        message_id: id.to_owned(),
        update,
    }
}

fn reasoning(id: &str, update: TextUpdate, finished: Option<Duration>) -> StreamObservation {
    StreamObservation::Reasoning {
        message_id: id.to_owned(),
        update,
        finished_duration: finished,
    }
}

fn completed_ids(completed: &[CompletedMessage]) -> Vec<(&str, &str)> {
    completed
        .iter()
        .map(|message| (message.message_id.as_str(), message.text.as_str()))
        .collect()
}

#[test]
fn a_text_message_is_emitted_once_when_the_next_text_message_starts() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();

    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![
            text("m1", TextUpdate::Set("Hel".to_owned())),
            text("m1", TextUpdate::Append("lo".to_owned())),
        ],
    );
    assert!(completed.is_empty(), "chunks never emit");

    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![text("m2", TextUpdate::Set("Next".to_owned()))],
    );
    assert_eq!(completed_ids(&completed), vec![("m1", "Hello")]);
    assert_eq!(completed[0].conversation_id, Some(conversation));

    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![text("m1", TextUpdate::Append("late".to_owned()))],
    );
    assert!(
        completed.is_empty(),
        "a late chunk for an emitted message does not re-emit"
    );

    let completed = state.finish(&stream, false);
    assert_eq!(completed_ids(&completed), vec![("m2", "Next")]);
}

#[test]
fn reasoning_between_two_text_messages_ends_the_first_and_emits_on_finish() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();

    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![
            text("t1", TextUpdate::Set("first".to_owned())),
            reasoning("r1", TextUpdate::Set("think".to_owned()), None),
            reasoning("r1", TextUpdate::Append("ing".to_owned()), None),
        ],
    );
    assert_eq!(completed_ids(&completed), vec![("t1", "first")]);
    assert!(matches!(completed[0].kind, CompletedKind::Text));

    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![
            reasoning(
                "r1",
                TextUpdate::Append(String::new()),
                Some(Duration::from_secs(3)),
            ),
            reasoning(
                "r1",
                TextUpdate::Append(String::new()),
                Some(Duration::from_secs(3)),
            ),
            text("t2", TextUpdate::Set("second".to_owned())),
        ],
    );
    assert_eq!(completed_ids(&completed), vec![("r1", "thinking")]);
    assert_eq!(
        completed[0].kind,
        CompletedKind::Reasoning {
            duration: Some(Duration::from_secs(3))
        }
    );

    let completed = state.finish(&stream, false);
    assert_eq!(completed_ids(&completed), vec![("t2", "second")]);
}

#[test]
fn a_text_message_still_streaming_is_emitted_when_the_stream_ends() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();
    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![text("only", TextUpdate::Set("done".to_owned()))],
    );
    assert!(completed.is_empty());
    let completed = state.finish(&stream, false);
    assert_eq!(completed_ids(&completed), vec![("only", "done")]);
    assert!(state.finish(&stream, false).is_empty(), "state is dropped");
}

#[test]
fn a_cancelled_stream_does_not_emit_its_partial_text() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();
    state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![text("partial", TextUpdate::Set("half".to_owned()))],
    );
    assert!(state.finish(&stream, true).is_empty());
}

#[test]
fn a_tool_call_message_ends_the_text_before_it() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();
    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![
            text("t1", TextUpdate::Set("before".to_owned())),
            StreamObservation::OtherMessage {
                message_id: "tool".to_owned(),
            },
            text("t2", TextUpdate::Set("after".to_owned())),
        ],
    );
    assert_eq!(completed_ids(&completed), vec![("t1", "before")]);
}

#[test]
fn a_conversation_split_attributes_messages_to_the_right_conversation() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let before = AIConversationId::new();
    let after = AIConversationId::new();
    let completed = state.apply_batch(
        &stream,
        before,
        Some(after),
        vec![
            text("old", TextUpdate::Set("in old".to_owned())),
            StreamObservation::ConversationSplit,
            text("new", TextUpdate::Set("in new".to_owned())),
            text("new2", TextUpdate::Set("also new".to_owned())),
        ],
    );
    assert_eq!(
        completed_ids(&completed),
        vec![("old", "in old"), ("new", "in new")]
    );
    assert_eq!(completed[0].conversation_id, Some(before));
    assert_eq!(completed[1].conversation_id, Some(after));

    let completed = state.finish(&stream, false);
    assert_eq!(completed_ids(&completed), vec![("new2", "also new")]);
    assert_eq!(completed[0].conversation_id, Some(after));
}

#[test]
fn reasoning_completes_once_on_the_first_update_that_carries_a_duration() {
    let mut state = StreamObserverState::default();
    let stream = stream_id();
    let conversation = AIConversationId::new();
    let completed = state.apply_batch(
        &stream,
        conversation,
        Some(conversation),
        vec![
            reasoning("r1", TextUpdate::Set("first ".to_owned()), None),
            reasoning(
                "r1",
                TextUpdate::Append("thought".to_owned()),
                Some(Duration::from_secs(1)),
            ),
            // A later replacement of the same message, as the server sometimes sends, is not
            // a second completion.
            reasoning(
                "r1",
                TextUpdate::Set("first thought, revised".to_owned()),
                Some(Duration::from_secs(1)),
            ),
            reasoning("r1", TextUpdate::Append(" more".to_owned()), None),
        ],
    );
    assert_eq!(completed_ids(&completed), vec![("r1", "first thought")]);
    assert!(state.finish(&stream, false).is_empty());
}

fn message(id: &str, body: Message) -> api::Message {
    api::Message {
        id: id.to_owned(),
        message: Some(body),
        ..Default::default()
    }
}

#[test]
fn a_stream_that_errors_still_reports_the_text_it_streamed() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        app.update(|ctx| {
            harness.hooks.install_bindings(
                vec![test_binding(
                    test_source_id("s"),
                    HookBoundary::ResponseComplete,
                    0,
                    None,
                )],
                ctx,
            )
        });
        let (conversation_id, stream) = harness.mock_stream(&mut app);
        let task_id = root_task_id(&app, conversation_id);
        stream.update(&mut app, |stream, ctx| {
            stream.emit_response_event_for_test(stream_init_event(), ctx);
            stream.emit_response_event_for_test(
                api::ResponseEvent {
                    r#type: Some(response_event::Type::ClientActions(
                        response_event::ClientActions {
                            actions: vec![api::ClientAction {
                                action: Some(Action::AddMessagesToTask(AddMessagesToTask {
                                    task_id: task_id.clone(),
                                    messages: vec![text_message(&task_id, "Half an ans")],
                                })),
                            }],
                        },
                    )),
                },
                ctx,
            );
            stream.exhaust_recovery_budget_for_test(ctx);
            stream.emit_error_event_for_test(Arc::new(AIApiError::UnexpectedEof), ctx);
            stream.emit_after_stream_finished_for_test(ctx);
        });
        settle(&mut app, |_| harness.hooks.adapter.encoded_count() == 1).await;
        let envelope = &harness.hooks.adapter.encoded_envelopes()[0];
        assert_eq!(envelope.conversation_id, conversation_id);
        assert!(matches!(
            &envelope.payload,
            HookPayload::ResponseComplete { text, .. } if text == "Half an ans"
        ));
    });
}

#[test]
fn an_update_to_an_earlier_tool_call_does_not_end_the_streaming_text() {
    App::test((), |mut app| async move {
        let harness = hook_test_app(&mut app);
        app.update(|ctx| {
            harness.hooks.install_bindings(
                vec![test_binding(
                    test_source_id("s"),
                    HookBoundary::ResponseComplete,
                    0,
                    None,
                )],
                ctx,
            )
        });
        let tool_call = |id: &str| {
            message(
                id,
                Message::ToolCall(ToolCall {
                    tool_call_id: id.to_owned(),
                    ..Default::default()
                }),
            )
        };
        let actions = vec![
            api::ClientAction {
                action: Some(Action::AddMessagesToTask(AddMessagesToTask {
                    task_id: "task".to_owned(),
                    messages: vec![
                        tool_call("call"),
                        message(
                            "t1",
                            Message::AgentOutput(AgentOutput {
                                text: "Hel".to_owned(),
                            }),
                        ),
                    ],
                })),
            },
            api::ClientAction {
                action: Some(Action::UpdateTaskMessage(UpdateTaskMessage {
                    task_id: "task".to_owned(),
                    message: Some(tool_call("call")),
                    mask: None,
                })),
            },
            api::ClientAction {
                action: Some(Action::AppendToMessageContent(AppendToMessageContent {
                    task_id: "task".to_owned(),
                    message: Some(message(
                        "t1",
                        Message::AgentOutput(AgentOutput {
                            text: "lo".to_owned(),
                        }),
                    )),
                    mask: None,
                })),
            },
        ];
        let observations =
            app.update(|ctx| collect_observations(&actions, harness.conversation_id, ctx));
        assert_eq!(
            observations,
            vec![
                StreamObservation::TaskCheckpoint,
                StreamObservation::OtherMessage {
                    message_id: "call".to_owned(),
                },
                text("t1", TextUpdate::Set("Hel".to_owned())),
                text("t1", TextUpdate::Append("lo".to_owned())),
            ],
            "the update to the tool call is not a new message"
        );

        let mut state = StreamObserverState::default();
        let stream = stream_id();
        let completed = state.apply_batch(
            &stream,
            harness.conversation_id,
            Some(harness.conversation_id),
            observations,
        );
        assert!(completed.is_empty());
        let completed = state.finish(&stream, false);
        assert_eq!(completed_ids(&completed), vec![("t1", "Hello")]);
    });
}

/// An Oz run's final answer is the summary of a server tool call, which the server sends as a
/// text message that keeps growing after the call is added, so the call must not end the text.
#[test]
fn a_server_tool_call_does_not_end_the_text_streaming_beside_it() {
    App::test((), |mut app| async move {
        let harness = hook_test_app(&mut app);
        app.update(|ctx| {
            harness.hooks.install_bindings(
                vec![test_binding(
                    test_source_id("s"),
                    HookBoundary::ResponseComplete,
                    0,
                    None,
                )],
                ctx,
            )
        });
        let actions = vec![
            api::ClientAction {
                action: Some(Action::AddMessagesToTask(AddMessagesToTask {
                    task_id: "task".to_owned(),
                    messages: vec![message(
                        "t1",
                        Message::AgentOutput(AgentOutput {
                            text: "The".to_owned(),
                        }),
                    )],
                })),
            },
            api::ClientAction {
                action: Some(Action::AddMessagesToTask(AddMessagesToTask {
                    task_id: "task".to_owned(),
                    messages: vec![message(
                        "finish",
                        Message::ToolCall(ToolCall {
                            tool_call_id: "finish".to_owned(),
                            tool: Some(Tool::Server(Server {
                                payload: "{}".to_owned(),
                            })),
                        }),
                    )],
                })),
            },
            api::ClientAction {
                action: Some(Action::AppendToMessageContent(AppendToMessageContent {
                    task_id: "task".to_owned(),
                    message: Some(message(
                        "t1",
                        Message::AgentOutput(AgentOutput {
                            text: " answer".to_owned(),
                        }),
                    )),
                    mask: None,
                })),
            },
        ];
        let observations =
            app.update(|ctx| collect_observations(&actions, harness.conversation_id, ctx));
        assert_eq!(
            observations,
            vec![
                StreamObservation::TaskCheckpoint,
                text("t1", TextUpdate::Set("The".to_owned())),
                StreamObservation::TaskCheckpoint,
                text("t1", TextUpdate::Append(" answer".to_owned())),
            ],
            "the server tool call is not observed"
        );

        let mut state = StreamObserverState::default();
        let stream = stream_id();
        let completed = state.apply_batch(
            &stream,
            harness.conversation_id,
            Some(harness.conversation_id),
            observations,
        );
        assert!(completed.is_empty());
        let completed = state.finish(&stream, false);
        assert_eq!(completed_ids(&completed), vec![("t1", "The answer")]);
    });
}

#[test]
fn collect_observations_reads_text_reasoning_and_splits_from_client_actions() {
    App::test((), |mut app| async move {
        let harness = hook_test_app(&mut app);
        let actions = vec![
            api::ClientAction {
                action: Some(Action::AddMessagesToTask(AddMessagesToTask {
                    task_id: "task".to_owned(),
                    messages: vec![
                        message(
                            "t1",
                            Message::AgentOutput(AgentOutput {
                                text: "Hi".to_owned(),
                            }),
                        ),
                        message(
                            "r1",
                            Message::AgentReasoning(AgentReasoning {
                                reasoning: "hm".to_owned(),
                                finished_duration: Some(prost_types::Duration {
                                    seconds: 2,
                                    nanos: 0,
                                }),
                            }),
                        ),
                    ],
                })),
            },
            api::ClientAction {
                action: Some(Action::AppendToMessageContent(AppendToMessageContent {
                    task_id: "task".to_owned(),
                    message: Some(message(
                        "t1",
                        Message::AgentOutput(AgentOutput {
                            text: " there".to_owned(),
                        }),
                    )),
                    mask: None,
                })),
            },
            api::ClientAction {
                action: Some(Action::StartNewConversation(Default::default())),
            },
        ];

        let conversation_id = harness.conversation_id;
        let observations = app.update(|ctx| collect_observations(&actions, conversation_id, ctx));
        assert!(
            observations.is_empty(),
            "an empty registry means nothing is collected"
        );

        let source = test_source_id("s");
        app.update(|ctx| {
            harness.hooks.install_bindings(
                vec![
                    test_binding(source.clone(), HookBoundary::ResponseComplete, 0, None),
                    test_binding(source.clone(), HookBoundary::ReasoningComplete, 0, None),
                ],
                ctx,
            )
        });
        assert!(
            app.update(|ctx| collect_observations(&actions, AIConversationId::new(), ctx))
                .is_empty(),
            "a conversation this client does not drive is not observed"
        );
        let observations = app.update(|ctx| collect_observations(&actions, conversation_id, ctx));
        assert_eq!(
            observations,
            vec![
                StreamObservation::TaskCheckpoint,
                text("t1", TextUpdate::Set("Hi".to_owned())),
                reasoning(
                    "r1",
                    TextUpdate::Set("hm".to_owned()),
                    Some(Duration::from_secs(2))
                ),
                text("t1", TextUpdate::Append(" there".to_owned())),
                StreamObservation::ConversationSplit,
            ]
        );

        // Applying the batch finishes the reasoning (it carries a duration) and the text (the
        // split ends it), so exactly two envelopes reach the adapter.
        let stream = stream_id();
        app.update(|ctx| {
            observe(
                &stream,
                conversation_id,
                Some(conversation_id),
                observations,
                &harness.active_session,
                ctx,
            )
        });
        settle(&mut app, |_| harness.hooks.adapter.encoded_count() == 2).await;
        let encoded = harness.hooks.adapter.encoded_envelopes();
        let kinds = encoded
            .iter()
            .map(|envelope| match &envelope.payload {
                HookPayload::ResponseComplete { message_id, text } => {
                    format!("text:{message_id}:{text}")
                }
                HookPayload::ReasoningComplete {
                    message_id, text, ..
                } => format!("reasoning:{message_id}:{text}"),
                HookPayload::SessionStart { .. }
                | HookPayload::PromptSubmit { .. }
                | HookPayload::ToolPre { .. }
                | HookPayload::ToolResult { .. }
                | HookPayload::ToolFailure { .. }
                | HookPayload::SubagentStart { .. }
                | HookPayload::TurnStop { .. } => "other".to_owned(),
            })
            .collect::<HashSet<_>>();
        assert_eq!(
            kinds,
            HashSet::from(["text:t1:Hi".to_owned(), "reasoning:r1:hm".to_owned()])
        );
        assert!(encoded.iter().all(|e| e.conversation_id == conversation_id));
    });
}

fn begin() -> Action {
    Action::BeginTransaction(BeginTransaction {})
}

fn commit() -> Action {
    Action::CommitTransaction(CommitTransaction {})
}

fn rollback() -> Action {
    Action::RollbackTransaction(RollbackTransaction {})
}

fn add(task_id: &str, messages: Vec<api::Message>) -> Action {
    Action::AddMessagesToTask(AddMessagesToTask {
        task_id: task_id.to_owned(),
        messages,
    })
}

fn output(task_id: &str, id: &str, text: &str) -> api::Message {
    api::Message {
        id: id.to_owned(),
        ..text_message(task_id, text)
    }
}

fn unfinished_reasoning(task_id: &str, id: &str, text: &str) -> api::Message {
    api::Message {
        message: Some(Message::AgentReasoning(AgentReasoning {
            reasoning: text.to_owned(),
            finished_duration: None,
        })),
        ..output(task_id, id, "")
    }
}

/// A reasoning message that arrives already finished, after a second of thought.
fn finished_reasoning(task_id: &str, id: &str, text: &str) -> api::Message {
    api::Message {
        message: Some(Message::AgentReasoning(AgentReasoning {
            reasoning: text.to_owned(),
            finished_duration: Some(prost_types::Duration {
                seconds: 1,
                nanos: 0,
            }),
        })),
        ..output(task_id, id, "")
    }
}

/// An update that carries `message` but lets only the fields `paths` name through.
fn update(message: api::Message, paths: &[&str]) -> Action {
    Action::UpdateTaskMessage(UpdateTaskMessage {
        task_id: message.task_id.clone(),
        message: Some(message),
        mask: Some(FieldMask {
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        }),
    })
}

/// How the native harness ends a reasoning message: with its duration and no text.
fn finish_reasoning(task_id: &str, id: &str) -> Action {
    update(
        finished_reasoning(task_id, id, ""),
        &["agent_reasoning.finished_duration"],
    )
}

fn describe(task_id: &str) -> Action {
    Action::UpdateTaskDescription(UpdateTaskDescription {
        task_id: task_id.to_owned(),
        description: "A description".to_owned(),
    })
}

fn server_tool_call(task_id: &str, id: &str) -> api::Message {
    api::Message {
        message: Some(Message::ToolCall(ToolCall {
            tool_call_id: id.to_owned(),
            tool: Some(Tool::Server(Server {
                payload: "{}".to_owned(),
            })),
        })),
        ..output(task_id, id, "")
    }
}

fn append_text(task_id: &str, id: &str, text: &str) -> Action {
    Action::AppendToMessageContent(AppendToMessageContent {
        task_id: task_id.to_owned(),
        message: Some(output(task_id, id, text)),
        mask: Some(FieldMask {
            paths: vec!["agent_output.text".to_owned()],
        }),
    })
}

enum StreamEnd {
    Finished,
    Cancelled,
}

fn response(id: &str, text: &str) -> String {
    format!("response:{id}:{text}")
}

fn thought(id: &str, text: &str, duration: Option<Duration>) -> String {
    format!("reasoning:{id}:{text}:{duration:?}")
}

/// Streams the batches `batches` builds for the root task into a new conversation whose
/// completion hooks are bound, and ends the stream. Returns the conversation, and once there are
/// `count` completions, each one the hooks saw with its conversation, sorted by its text, since
/// detached dispatches finish in any order.
async fn completions_reported(
    app: &mut App,
    batches: impl FnOnce(&str) -> Vec<Vec<Action>>,
    end: StreamEnd,
    count: usize,
) -> (AIConversationId, Vec<(AIConversationId, String)>) {
    let harness = controller_harness(app);
    let source = test_source_id("s");
    app.update(|ctx| {
        harness.hooks.install_bindings(
            vec![
                test_binding(source.clone(), HookBoundary::ResponseComplete, 0, None),
                test_binding(source.clone(), HookBoundary::ReasoningComplete, 0, None),
            ],
            ctx,
        )
    });
    let (conversation_id, stream) = harness.mock_stream(app);
    let task_id = root_task_id(app, conversation_id);
    stream.update(app, |stream, ctx| {
        stream.emit_response_event_for_test(stream_init_event(), ctx);
        stream.emit_response_event_for_test(create_task_with_messages(&task_id, Vec::new()), ctx);
        for actions in batches(&task_id) {
            stream.emit_response_event_for_test(
                api::ResponseEvent {
                    r#type: Some(response_event::Type::ClientActions(
                        response_event::ClientActions {
                            actions: actions
                                .into_iter()
                                .map(|action| api::ClientAction {
                                    action: Some(action),
                                })
                                .collect(),
                        },
                    )),
                },
                ctx,
            );
        }
    });
    match end {
        StreamEnd::Finished => stream.update(app, |stream, ctx| {
            stream.emit_response_event_for_test(done_event(), ctx);
            stream.emit_after_stream_finished_for_test(ctx);
        }),
        StreamEnd::Cancelled => harness.update_controller(app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        }),
    }
    settle(app, |_| harness.hooks.adapter.encoded_count() >= count).await;
    let_background_work_settle(app).await;

    let mut reported = harness
        .hooks
        .adapter
        .encoded_envelopes()
        .iter()
        .map(|envelope| {
            let completion = match &envelope.payload {
                HookPayload::ResponseComplete { message_id, text } => response(message_id, text),
                HookPayload::ReasoningComplete {
                    message_id,
                    text,
                    duration,
                } => thought(message_id, text, *duration),
                HookPayload::SessionStart { .. }
                | HookPayload::PromptSubmit { .. }
                | HookPayload::ToolPre { .. }
                | HookPayload::ToolResult { .. }
                | HookPayload::ToolFailure { .. }
                | HookPayload::SubagentStart { .. }
                | HookPayload::TurnStop { .. } => "other".to_owned(),
            };
            (envelope.conversation_id, completion)
        })
        .collect::<Vec<_>>();
    reported.sort_by(|(_, a), (_, b)| a.cmp(b));
    (conversation_id, reported)
}

/// The text and finished reasoning messages `conversation_id` holds, written as the completions
/// are and sorted.
fn completions_kept(app: &App, conversation_id: AIConversationId) -> Vec<String> {
    let mut kept = BlocklistAIHistoryModel::handle(app).read(app, |history, _| {
        history
            .conversation(&conversation_id)
            .expect("the conversation exists")
            .compute_active_tasks()
            .into_iter()
            .flat_map(|task| task.messages)
            .filter_map(|message| {
                if let Some(Message::AgentOutput(output)) = &message.message {
                    Some(response(&message.id, &output.text))
                } else if let Some(Message::AgentReasoning(reasoning)) = &message.message {
                    let duration = proto_duration(reasoning.finished_duration.as_ref()?);
                    Some(thought(&message.id, &reasoning.reasoning, duration))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    });
    kept.sort();
    kept
}

/// Checks the completions of a stream (see [`completions_reported`]) against `expected`, in any
/// order, and against what the conversation holds once a stream has finished: the hooks report
/// every message the user keeps, with the text they keep.
async fn assert_completions_reported(
    app: &mut App,
    batches: impl FnOnce(&str) -> Vec<Vec<Action>>,
    end: StreamEnd,
    expected: &[&str],
) {
    let finished = matches!(end, StreamEnd::Finished);
    let (conversation_id, reported) = completions_reported(app, batches, end, expected.len()).await;
    assert!(reported.iter().all(|(id, _)| *id == conversation_id));
    let reported = reported
        .into_iter()
        .map(|(_, completion)| completion)
        .collect::<Vec<_>>();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(reported, expected, "what the hooks reported");
    if finished {
        assert_eq!(
            completions_kept(app, conversation_id),
            expected,
            "what the conversation kept"
        );
    }
}

/// The native harness withdraws a turn whose command it will not send and asks the model again.
#[test]
fn a_withdrawn_turn_is_not_reported_and_its_retry_is() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![begin(), add(task, vec![output(task, "out-1", "WITHDRAWN")])],
                    vec![append_text(task, "out-1", " text")],
                    vec![rollback(), add(task, Vec::new())],
                    vec![
                        begin(),
                        add(task, vec![output(task, "out-2", "Retry text")]),
                    ],
                    vec![commit()],
                ]
            },
            StreamEnd::Finished,
            &["response:out-2:Retry text"],
        )
        .await;
    });
}

#[test]
fn a_withdrawn_turn_reports_neither_its_finished_reasoning_nor_its_text() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![
                        begin(),
                        add(task, vec![finished_reasoning(task, "think-1", "WITHDRAWN")]),
                    ],
                    vec![add(task, vec![output(task, "out-1", "WITHDRAWN text")])],
                    vec![rollback(), add(task, Vec::new())],
                    vec![
                        begin(),
                        add(task, vec![output(task, "out-2", "Retry text")]),
                    ],
                    vec![commit()],
                ]
            },
            StreamEnd::Finished,
            &["response:out-2:Retry text"],
        )
        .await;
    });
}

/// The turn that reaches the harness's limit is withdrawn and the stream ends with nothing after
/// it.
#[test]
fn a_withdrawn_last_turn_is_not_reported_when_the_stream_ends() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![
                        begin(),
                        add(task, vec![finished_reasoning(task, "think-1", "Plan")]),
                    ],
                    vec![commit()],
                    vec![begin(), add(task, vec![output(task, "out-2", "WITHDRAWN")])],
                    vec![rollback(), add(task, Vec::new())],
                ]
            },
            StreamEnd::Finished,
            &["reasoning:think-1:Plan:Some(1s)"],
        )
        .await;
    });
}

#[test]
fn a_committed_turn_reports_its_reasoning_and_text() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![
                        begin(),
                        add(task, vec![finished_reasoning(task, "think-1", "Plan")]),
                    ],
                    vec![add(task, vec![output(task, "out-1", "Hel")])],
                    vec![append_text(task, "out-1", "lo")],
                    vec![commit()],
                ]
            },
            StreamEnd::Finished,
            &["reasoning:think-1:Plan:Some(1s)", "response:out-1:Hello"],
        )
        .await;
    });
}

/// The client commits the open transaction of a cancelled stream. As without a transaction, the
/// text still streaming when the stream is cancelled is not reported.
#[test]
fn a_stream_cancelled_inside_a_transaction_reports_what_finished_once() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![begin(), add(task, vec![output(task, "out-1", "First")])],
                    vec![add(task, vec![finished_reasoning(task, "think-1", "Plan")])],
                    vec![add(task, vec![output(task, "out-2", "Half an ans")])],
                ]
            },
            StreamEnd::Cancelled,
            &["reasoning:think-1:Plan:Some(1s)", "response:out-1:First"],
        )
        .await;
    });
}

/// A rollback restores a task as it was when the transaction first saved it, so text appended to an
/// earlier message before that stays, and the hook reports it.
#[test]
fn a_message_from_before_a_rolled_back_transaction_is_still_reported() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(task, vec![output(task, "out-1", "Hel")])],
                    vec![begin(), append_text(task, "out-1", "lo")],
                    vec![rollback(), add(task, Vec::new())],
                ]
            },
            StreamEnd::Finished,
            &["response:out-1:Hello"],
        )
        .await;
    });
}

/// Creating or describing a task saves it as adding messages does, whatever is added.
#[test]
fn text_appended_after_the_transaction_saved_the_task_is_not_reported_once_rolled_back() {
    let saves_the_task: [fn(&str) -> Action; 3] = [
        describe,
        |task| add(task, vec![server_tool_call(task, "call-1")]),
        |task| add(task, Vec::new()),
    ];
    for save in saves_the_task {
        App::test((), |mut app| async move {
            assert_completions_reported(
                &mut app,
                |task| {
                    vec![
                        vec![add(task, vec![output(task, "out-1", "Hel")])],
                        vec![begin(), append_text(task, "out-1", "lo"), save(task)],
                        vec![append_text(task, "out-1", " WITHDRAWN")],
                        vec![rollback(), add(task, Vec::new())],
                        vec![append_text(task, "out-1", "!")],
                    ]
                },
                StreamEnd::Finished,
                &["response:out-1:Hello!"],
            )
            .await;
        });
    }
}

#[test]
fn a_retry_that_reuses_the_withdrawn_message_ids_is_reported() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![
                        begin(),
                        add(
                            task,
                            vec![
                                finished_reasoning(task, "think-1", "WITHDRAWN"),
                                output(task, "out-1", "WITHDRAWN"),
                                output(task, "out-2", "WITHDRAWN"),
                            ],
                        ),
                    ],
                    vec![rollback(), add(task, Vec::new())],
                    vec![
                        begin(),
                        add(
                            task,
                            vec![
                                finished_reasoning(task, "think-1", "Plan"),
                                output(task, "out-1", "Retry text"),
                            ],
                        ),
                    ],
                    vec![commit()],
                ]
            },
            StreamEnd::Finished,
            &[
                "reasoning:think-1:Plan:Some(1s)",
                "response:out-1:Retry text",
            ],
        )
        .await;
    });
}

/// Without the withdrawn message, the text before it was never ended.
#[test]
fn text_that_only_a_withdrawn_message_followed_goes_on_streaming() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(task, vec![output(task, "out-1", "Hel")])],
                    vec![begin(), add(task, vec![output(task, "out-2", "WITHDRAWN")])],
                    vec![rollback(), add(task, Vec::new())],
                    vec![append_text(task, "out-1", "lo")],
                ]
            },
            StreamEnd::Finished,
            &["response:out-1:Hello"],
        )
        .await;
    });
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(task, vec![output(task, "out-1", "Half an ans")])],
                    vec![begin(), add(task, vec![output(task, "out-2", "WITHDRAWN")])],
                    vec![rollback(), add(task, Vec::new())],
                ]
            },
            StreamEnd::Cancelled,
            &[],
        )
        .await;
    });
}

#[test]
fn text_from_before_a_transaction_is_reported_once_a_committed_message_follows_it() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(task, vec![output(task, "out-1", "First")])],
                    vec![
                        begin(),
                        add(task, vec![output(task, "out-2", "Half an ans")]),
                    ],
                    vec![commit()],
                ]
            },
            StreamEnd::Cancelled,
            &["response:out-1:First"],
        )
        .await;
    });
}

/// Reasoning that a withdrawn update finished is unfinished again.
#[test]
fn reasoning_from_before_a_transaction_is_reported_when_an_update_that_stays_finishes_it() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(
                        task,
                        vec![unfinished_reasoning(task, "think-1", "Plan")],
                    )],
                    vec![
                        begin(),
                        describe(task),
                        update(
                            finished_reasoning(task, "think-1", "WITHDRAWN"),
                            &["agent_reasoning"],
                        ),
                    ],
                    vec![rollback()],
                    vec![update(
                        finished_reasoning(task, "think-1", "Plan B"),
                        &["agent_reasoning"],
                    )],
                ]
            },
            StreamEnd::Finished,
            &["reasoning:think-1:Plan B:Some(1s)"],
        )
        .await;
    });
}

#[test]
fn reasoning_the_harness_finishes_is_reported_with_the_text_it_streamed() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                let more = api::Message {
                    message: Some(Message::AgentReasoning(AgentReasoning {
                        reasoning: "an".to_owned(),
                        finished_duration: None,
                    })),
                    ..output(task, "think-1", "")
                };
                vec![
                    vec![
                        begin(),
                        add(task, vec![unfinished_reasoning(task, "think-1", "Pl")]),
                    ],
                    vec![Action::AppendToMessageContent(AppendToMessageContent {
                        task_id: task.to_owned(),
                        message: Some(more),
                        mask: Some(FieldMask {
                            paths: vec!["agent_reasoning.reasoning".to_owned()],
                        }),
                    })],
                    vec![finish_reasoning(task, "think-1")],
                    vec![add(task, vec![output(task, "out-1", "Answer")])],
                    vec![commit()],
                ]
            },
            StreamEnd::Finished,
            &["reasoning:think-1:Plan:Some(1s)", "response:out-1:Answer"],
        )
        .await;
    });
}

/// The conversation takes only the fields an update's mask names, whatever else it carries.
#[test]
fn what_an_updates_mask_leaves_out_is_not_reported() {
    App::test((), |mut app| async move {
        assert_completions_reported(
            &mut app,
            |task| {
                vec![
                    vec![add(task, vec![unfinished_reasoning(task, "think-1", "Pl")])],
                    vec![update(
                        finished_reasoning(task, "think-1", "Plan"),
                        &["agent_reasoning.reasoning"],
                    )],
                    vec![add(task, vec![output(task, "out-1", "Hel")])],
                    vec![
                        update(
                            output(task, "out-1", "MASKED OUT"),
                            &["server_message_data"],
                        ),
                        update(
                            finished_reasoning(task, "think-1", "MASKED OUT"),
                            &["server_message_data"],
                        ),
                    ],
                    vec![append_text(task, "out-1", "lo")],
                ]
            },
            StreamEnd::Finished,
            &["response:out-1:Hello"],
        )
        .await;
    });
}

/// A split leaves the transaction with the old conversation, so a later rollback finds none in the
/// new one and withdraws nothing.
#[test]
fn a_split_inside_a_transaction_reports_each_message_in_its_own_conversation() {
    App::test((), |mut app| async move {
        let (old, reported) = completions_reported(
            &mut app,
            |task| {
                let new_task = "new-root";
                vec![
                    vec![begin(), add(task, vec![output(task, "out-1", "Old")])],
                    vec![
                        Action::StartNewConversation(StartNewConversation {
                            start_from_message_id: "out-1".to_owned(),
                        }),
                        Action::CreateTask(CreateTask {
                            task: Some(api::Task {
                                id: new_task.to_owned(),
                                ..Default::default()
                            }),
                        }),
                        add(
                            new_task,
                            vec![finished_reasoning(new_task, "think-2", "New")],
                        ),
                    ],
                    vec![rollback()],
                ]
            },
            StreamEnd::Finished,
            2,
        )
        .await;
        let [(new, thought), (first, answer)] = reported.as_slice() else {
            panic!("expected two completions, got {reported:?}");
        };
        assert_eq!(thought, "reasoning:think-2:New:Some(1s)");
        assert_eq!(answer, "response:out-1:Old");
        assert_eq!(*first, old);
        assert_ne!(*new, old);
        assert_eq!(
            completions_kept(&app, *new),
            ["reasoning:think-2:New:Some(1s)"]
        );
    });
}
