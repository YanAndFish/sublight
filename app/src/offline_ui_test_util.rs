//! Helpers for tests of the views whose content the offline gates decide.

use std::cell::RefCell;
use std::rc::Rc;

use ai_types::AIConversationId;
use warpui::elements::Empty;
use warpui::platform::WindowStyle;
use warpui::{
    App, AppContext, Element, Entity, EntityId, SingletonEntity as _, TypedActionView, View,
    ViewHandle, WindowId,
};

use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::AIConversation;
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::terminal::TerminalView;
use crate::workspace::{ToastStack, ToastStackEvent};

/// The root of a window that holds a view moved out of the window it was built in.
struct Holder;

impl Entity for Holder {
    type Event = ();
}

impl View for Holder {
    fn ui_name() -> &'static str {
        "Holder"
    }

    fn render(&self, _: &AppContext) -> Box<dyn Element> {
        Empty::new().finish()
    }
}

impl TypedActionView for Holder {
    type Action = ();
}

/// Moves `view` out of `window` into a window of its own that is never drawn, and returns that
/// window. [`App::has_window_invalidations`] of it then tells whether `view` asked to be redrawn
/// since: no other view of it asks, and no drawing clears the request.
pub(crate) fn move_to_an_undrawn_window(
    app: &mut App,
    view: EntityId,
    window: WindowId,
) -> WindowId {
    let (undrawn, _) = app.add_window(WindowStyle::NotStealFocus, |_| Holder);
    app.update(|ctx| {
        assert!(
            ctx.transfer_view_to_window(view, window, undrawn),
            "the view moves to the new window"
        );
    });
    // Replaces the callback that draws an invalidated window and so clears its invalidations.
    app.on_window_invalidated(undrawn, |_, _| {});
    undrawn
}

/// Opens `conversation` in the pane's agent view, the way selecting it does in a pane the app
/// tracks.
pub(crate) fn open_in_agent_view(
    app: &mut App,
    pane: &ViewHandle<TerminalView>,
    conversation: AIConversation,
) -> AIConversationId {
    let id = conversation.id();
    let surface = pane.id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.restore_conversations(surface, vec![conversation], ctx);
        });
    });
    let (controller, session) = pane.read(app, |view, _| {
        (
            view.agent_view_controller().clone(),
            view.active_session().clone(),
        )
    });
    ActiveAgentViewsModel::handle(&*app).update(app, |views, ctx| {
        views.register_agent_view_controller(&controller, &session, surface, ctx);
    });
    controller.update(app, |controller, ctx| {
        controller
            .try_enter_agent_view(Some(id), AgentViewEntryOrigin::ConversationSelector, ctx)
            .expect("the agent view opens")
    })
}

/// The text of every toast shown from now on.
pub(crate) fn record_toasts(app: &mut App) -> Rc<RefCell<Vec<String>>> {
    let toasts = app.add_singleton_model(|_| ToastStack);
    let shown = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&shown);
    app.update(|ctx| {
        ctx.subscribe_to_model(&toasts, move |_, event, _| {
            if let ToastStackEvent::AddEphemeralToast { toast, .. }
            | ToastStackEvent::AddPersistentToast { toast, .. } = event
            {
                recorded.borrow_mut().push(toast.main_text().to_owned());
            }
        });
    });
    shown
}
