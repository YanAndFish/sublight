//! Warp Home
//!
//! This is the landing page for new tabs if session creation isn't supported (e.g. on the web).
//! It's barebones at the moment, but may grow into a more full-featured admin experience.

use warpui::ViewContext;

use super::view::Workspace;
use crate::pane_group::{AnyPaneContent, FilePane};

const WARP_HOME_TITLE: &str = concat!("Welcome to ", warp_core::product_name!(), " on Web");
const WARP_HOME_CONTENT: &str = concat!(
    "\nWelcome to ",
    warp_core::product_name!(),
    " on Web - your browser-based home for ",
    warp_core::product_name!(),
    "! \nUse ",
    warp_core::product_name!(),
    " on Web to:\n* Join Shared Sessions\n* Create, View, and Edit Drive Objects\n* Manage your ",
    warp_core::product_name!(),
    " Settings\n\n",
    warp_core::product_name!(),
    " on Web can also be used by your teammates and peers who don't have ",
    warp_core::product_name!(),
    " downloaded yet to view your shared sessions, notebooks, and workflows."
);

/// Create a static "home page" pane.
pub fn create_home_pane(ctx: &mut ViewContext<Workspace>) -> Box<dyn AnyPaneContent> {
    let pane = FilePane::new(
        None,
        None,
        #[cfg(feature = "local_fs")]
        None,
        ctx,
    );
    pane.file_view(ctx).update(ctx, |pane, ctx| {
        pane.open_static(WARP_HOME_TITLE, WARP_HOME_CONTENT, ctx);
    });
    Box::new(pane)
}
