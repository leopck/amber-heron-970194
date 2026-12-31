//! The app: its main window, the slot the devices slice fills, and the global shortcut.
pub mod shell;
pub mod shortcut;

use gpui::{App, AppContext, Bounds, QuitMode, WindowBounds, WindowOptions, px, size};

use crate::theme::{Mode, Theme};

const WINDOW_WIDTH: f32 = 1280.0;
const WINDOW_HEIGHT: f32 = 860.0;

pub fn run(cx: &mut App) {
    cx.set_global(Theme::new(Mode::from_appearance(cx.window_appearance())));
    // Closing the window keeps AgentHub running (notifications, devices, the shortcut); Quit ends it.
    cx.set_quit_mode(QuitMode::Explicit);
    crate::chat::view::bind_keys(cx);
    if let Err(e) = shortcut::install(cx) {
        log::error!("the global shortcut is not available: {e}");
    }
    open_main_window(cx);
    cx.activate(true);
}

/// Opens the main window; also what clicking the Dock icon does after the window was closed.
pub fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: true, ..Default::default() };
    cx.open_window(options, |window, cx| cx.new(|cx| shell::Shell::new(window, cx))).detach();
}
