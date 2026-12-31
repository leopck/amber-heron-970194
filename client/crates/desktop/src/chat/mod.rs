//! The conversations: the list of them, the open one (rows, how they are built and drawn, selection), the composer.
pub mod admission;
pub mod composer;
pub mod items;
pub mod library;
pub mod links;
pub mod model;
pub mod page;
pub mod prepare;
pub mod render;
pub mod row;
pub mod selection;
pub mod sidebar;
pub mod source;
pub mod style;
pub mod view;

/// A core event, on the UI thread: the chat follows conversations, turns and the connection, and ignores the rest.
pub fn on_event(event: &agenthub_core::Event, cx: &mut gpui::App) {
    library::on_event(event, cx);
}
