//! Helpers for tests of the views whose content the offline gates decide.

use warpui::elements::Empty;
use warpui::platform::WindowStyle;
use warpui::{App, AppContext, Element, Entity, EntityId, TypedActionView, View, WindowId};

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
