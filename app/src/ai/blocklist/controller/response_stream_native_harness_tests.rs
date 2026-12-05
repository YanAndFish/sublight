//! How a response stream that ends early is treated, for a harness that authors the stream
//! in process: it must end every stream with `StreamFinished`.

use std::sync::{Arc, Mutex};

use warp_multi_agent_api::response_event::{self, StreamFinished, StreamInit, stream_finished};
use warp_multi_agent_api::{ClientAction, ResponseEvent};
use warpui::{App, Entity, ModelContext, ModelHandle};

use super::{RecoveryBudget, ResponseStream, ResponseStreamEvent, ResponseStreamId};
use crate::test_util::terminal::initialize_app_for_terminal_view;

struct StreamEventRecorder {
    events: Arc<Mutex<Vec<String>>>,
}

impl Entity for StreamEventRecorder {
    type Event = ();
}

struct RecordedStream {
    stream: ModelHandle<ResponseStream>,
    _recorder: ModelHandle<StreamEventRecorder>,
    events: Arc<Mutex<Vec<String>>>,
}

fn new_stream(app: &mut App) -> RecordedStream {
    initialize_app_for_terminal_view(app);
    let stream = app.add_model(|_| ResponseStream::new_for_test(ResponseStreamId::new_for_test()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let subscribed = stream.clone();
    let recorder = app.add_model(|ctx: &mut ModelContext<StreamEventRecorder>| {
        ctx.subscribe_to_model(&subscribed, |me, _, event, _| {
            let line = match event {
                ResponseStreamEvent::ReceivedEvent(event) => match event.consume() {
                    Some(Ok(_)) => "event".to_owned(),
                    Some(Err(error)) => format!("error:{error:?}"),
                    None => "consumed".to_owned(),
                },
                ResponseStreamEvent::WaitingForNetwork { waiting } => {
                    format!("waiting_for_network:{waiting}")
                }
                ResponseStreamEvent::AfterStreamFinished { cancellation } => {
                    format!("after_stream_finished:cancelled={}", cancellation.is_some())
                }
            };
            me.events.lock().unwrap().push(line);
        });
        StreamEventRecorder {
            events: events.clone(),
        }
    });
    RecordedStream {
        stream,
        _recorder: recorder,
        events,
    }
}

fn init() -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Init(StreamInit {
            request_id: "req-1".to_owned(),
            conversation_id: "harness-conversation".to_owned(),
            run_id: String::new(),
        })),
    }
}

fn empty_client_actions() -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::ClientActions(
            response_event::ClientActions {
                actions: Vec::<ClientAction>::new(),
            },
        )),
    }
}

fn done() -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Finished(StreamFinished {
            reason: Some(stream_finished::Reason::Done(stream_finished::Done {})),
            ..Default::default()
        })),
    }
}

/// Feeds `events` and then ends the transport, as the network stream ending does.
fn stream_then_end(
    app: &mut App,
    stream: &ModelHandle<ResponseStream>,
    events: Vec<ResponseEvent>,
) {
    stream.update(app, |stream, ctx| {
        for event in events {
            stream.emit_response_event_for_test(event, ctx);
        }
        let request_id = stream.current_request_id.expect("a request is in flight");
        stream.on_response_stream_complete(request_id, ctx);
    });
}

#[test]
fn a_stream_ending_with_stream_finished_completes_without_an_error() {
    App::test((), |mut app| async move {
        let RecordedStream {
            stream,
            events,
            _recorder,
        } = new_stream(&mut app);
        stream_then_end(
            &mut app,
            &stream,
            vec![init(), empty_client_actions(), done()],
        );
        assert_eq!(
            events.lock().unwrap().as_slice(),
            [
                "event",
                "event",
                "event",
                "after_stream_finished:cancelled=false"
            ]
        );
    });
}

#[test]
fn a_stream_cut_after_client_actions_surfaces_unexpected_eof_and_schedules_a_resume() {
    App::test((), |mut app| async move {
        let RecordedStream {
            stream,
            events,
            _recorder,
        } = new_stream(&mut app);
        stream.update(&mut app, |stream, _| {
            stream.recovery = RecoveryBudget::fresh()
        });
        stream_then_end(&mut app, &stream, vec![init(), empty_client_actions()]);
        assert_eq!(
            events.lock().unwrap().as_slice(),
            [
                "event",
                "event",
                "error:UnexpectedEof",
                "after_stream_finished:cancelled=false"
            ]
        );
        assert!(stream.read(&app, |stream, _| {
            stream.should_resume_conversation_after_stream_finished()
        }));
    });
}

#[test]
fn a_stream_cut_after_client_actions_ends_in_error_when_it_may_not_resume() {
    App::test((), |mut app| async move {
        let RecordedStream {
            stream,
            events,
            _recorder,
        } = new_stream(&mut app);
        stream.update(&mut app, |stream, _| {
            stream.recovery = RecoveryBudget::fresh().without_resume()
        });
        stream_then_end(&mut app, &stream, vec![init(), empty_client_actions()]);
        assert_eq!(
            events.lock().unwrap().as_slice(),
            [
                "event",
                "event",
                "error:UnexpectedEof",
                "after_stream_finished:cancelled=false"
            ]
        );
        assert!(!stream.read(&app, |stream, _| {
            stream.should_resume_conversation_after_stream_finished()
        }));
    });
}

#[test]
fn a_stream_cut_before_any_client_action_is_retried_without_surfacing_an_error() {
    App::test((), |mut app| async move {
        let RecordedStream {
            stream,
            events,
            _recorder,
        } = new_stream(&mut app);
        stream.update(&mut app, |stream, _| {
            stream.recovery = RecoveryBudget::fresh()
        });
        stream_then_end(&mut app, &stream, vec![init()]);
        let recorded = events.lock().unwrap().clone();
        assert!(
            recorded
                .iter()
                .all(|line| !line.starts_with("error") && !line.starts_with("after_stream")),
            "{recorded:?}"
        );
        assert!(stream.read(&app, |stream, _| stream.deferred_retry_pending));
    });
}
