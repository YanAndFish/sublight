use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use futures::FutureExt as _;
use warpui::r#async::Timer;
use warpui::{App, ModelHandle};

use super::*;
use crate::ai::agent_sdk::driver::harness::acp::local::{
    PermissionChoice, PermissionChoiceKind, PermissionSubject,
};

fn prompt(command: &str) -> PermissionPrompt {
    PermissionPrompt {
        title: command.to_owned(),
        subject: PermissionSubject::Command(command.to_owned()),
        options: vec![PermissionChoice {
            id: "once".to_owned(),
            label: "Allow once".to_owned(),
            kind: PermissionChoiceKind::AllowOnce,
        }],
    }
}

struct Requests {
    model: ModelHandle<ExternalPermissionRequests>,
    changed: Rc<RefCell<Vec<AIConversationId>>>,
}

impl Requests {
    fn new(app: &mut App) -> Self {
        let model = app.add_model(|_| ExternalPermissionRequests::default());
        let changed = Rc::<RefCell<Vec<AIConversationId>>>::default();
        let recorded = changed.clone();
        app.update(|ctx| {
            ctx.subscribe_to_model(&model, move |_, event, _| match event {
                ExternalPermissionEvent::Changed(id) => recorded.borrow_mut().push(*id),
            });
        });
        Self { model, changed }
    }

    fn ask(&self, app: &mut App, id: AIConversationId, command: &str) -> PermissionAnswer {
        self.model.update(app, |requests, ctx| {
            requests.ask(id, AIAgentExchangeId::new(), prompt(command), ctx)
        })
    }

    /// The command of the request the conversation asks now.
    fn current(&self, app: &App, id: AIConversationId) -> Option<String> {
        self.model.read(app, |requests, _| {
            requests
                .current(id)
                .map(|request| request.prompt.title.clone())
        })
    }

    fn current_id(&self, app: &App, id: AIConversationId) -> PermissionRequestId {
        self.model
            .read(app, |requests, _| {
                requests.current(id).map(|request| request.id)
            })
            .expect("a request is waiting")
    }

    fn answer(&self, app: &mut App, id: AIConversationId, option_id: Option<&str>) {
        let request = self.current_id(app, id);
        self.model.update(app, |requests, ctx| {
            requests.answer(id, request, option_id.map(str::to_owned), ctx);
        });
    }
}

#[test]
fn requests_are_asked_one_at_a_time_in_arrival_order() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let id = AIConversationId::new();
        let first = requests.ask(&mut app, id, "first");
        let second = requests.ask(&mut app, id, "second");

        assert_eq!(requests.current(&app, id).as_deref(), Some("first"));
        requests.answer(&mut app, id, Some("once"));
        assert_eq!(first.chosen().await.as_deref(), Some("once"));

        assert_eq!(requests.current(&app, id).as_deref(), Some("second"));
        requests.answer(&mut app, id, Some("reject"));
        assert_eq!(second.chosen().await.as_deref(), Some("reject"));

        assert_eq!(requests.current(&app, id), None);
        assert_eq!(*requests.changed.borrow(), [id, id, id, id]);
    });
}

#[test]
fn declining_answers_cancelled() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let id = AIConversationId::new();
        let answer = requests.ask(&mut app, id, "first");

        requests.answer(&mut app, id, None);

        assert_eq!(answer.chosen().await, None);
        assert_eq!(requests.current(&app, id), None);
    });
}

#[test]
fn an_answer_for_a_request_no_longer_asked_is_ignored() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let id = AIConversationId::new();
        let first = requests.ask(&mut app, id, "first");
        let stale = requests.current_id(&app, id);
        requests.answer(&mut app, id, Some("once"));
        let second = requests.ask(&mut app, id, "second");

        requests.model.update(&mut app, |requests, ctx| {
            requests.answer(id, stale, Some("always".to_owned()), ctx);
        });

        assert_eq!(first.chosen().await.as_deref(), Some("once"));
        assert_eq!(requests.current(&app, id).as_deref(), Some("second"));
        assert_eq!(second.chosen().now_or_never(), None, "still waiting");
    });
}

#[test]
fn a_request_the_agent_stops_waiting_for_is_withdrawn() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let id = AIConversationId::new();
        let first = requests.ask(&mut app, id, "first");
        let _second = requests.ask(&mut app, id, "second");

        drop(first);
        // The withdrawal reaches the model through a spawned future.
        for _ in 0..1000 {
            if requests.current(&app, id).as_deref() != Some("first") {
                break;
            }
            Timer::after(Duration::from_millis(1)).await;
        }

        assert_eq!(requests.current(&app, id).as_deref(), Some("second"));
        assert_eq!(requests.changed.borrow().len(), 3);
    });
}

#[test]
fn a_conversations_requests_move_to_its_latest_exchange() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let id = AIConversationId::new();
        let _first = requests.ask(&mut app, id, "first");
        let _second = requests.ask(&mut app, id, "second");
        let latest = AIAgentExchangeId::new();
        let exchange = |app: &App| {
            requests.model.read(app, |requests, _| {
                requests.current(id).map(|request| request.exchange_id)
            })
        };

        requests.model.update(&mut app, |requests, ctx| {
            requests.show_in_exchange(id, latest, ctx);
            requests.show_in_exchange(id, latest, ctx);
        });
        assert_eq!(exchange(&app), Some(latest));
        assert_eq!(
            requests.changed.borrow().len(),
            3,
            "a move to where they are is no change"
        );

        requests.answer(&mut app, id, Some("once"));
        assert_eq!(
            exchange(&app),
            Some(latest),
            "the next request shows in the same block"
        );
    });
}

#[test]
fn clearing_a_conversation_cancels_its_requests_and_no_other() {
    App::test((), |mut app| async move {
        let requests = Requests::new(&mut app);
        let cleared = AIConversationId::new();
        let other = AIConversationId::new();
        let first = requests.ask(&mut app, cleared, "first");
        let second = requests.ask(&mut app, cleared, "second");
        let kept = requests.ask(&mut app, other, "kept");

        requests
            .model
            .update(&mut app, |requests, ctx| requests.clear(cleared, ctx));

        assert_eq!(first.chosen().await, None);
        assert_eq!(second.chosen().await, None);
        assert_eq!(requests.current(&app, cleared), None);
        assert_eq!(requests.current(&app, other).as_deref(), Some("kept"));
        requests.answer(&mut app, other, Some("once"));
        assert_eq!(kept.chosen().await.as_deref(), Some("once"));
    });
}
