//! Another device's screen in a window of its own.
pub mod composition;
pub mod fit;
pub mod keyboard;
pub mod pictures;
pub mod pointer;
pub mod source;
pub mod stages;
pub mod synthetic;
pub mod tiles;
pub mod view;

use agenthub_core::{Platform, ScreenSize};
use gpui::{App, AppContext, Bounds, SharedString, Task, TitlebarOptions, WindowBounds, WindowHandle, WindowOptions, px, size};

pub use view::RemoteScreenView;

const FIRST_SIZE: (f32, f32) = (1100., 720.);
/// The largest share of the display a new screen window takes.
const DISPLAY_SHARE: f32 = 0.85;

/// Opens a window for `device_name`'s screen, showing that it is opening.
pub fn open_window(device_name: SharedString, target: Platform, cx: &mut App) -> Task<gpui::Result<WindowHandle<RemoteScreenView>>> {
    let bounds = Bounds::centered(None, size(px(FIRST_SIZE.0), px(FIRST_SIZE.1)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some(format!("{device_name} — AgentHub").into()), ..Default::default() }),
        focus: true,
        // A screen being watched keeps its full frame rate while the person works in another window.
        inactive_frame_interval: None,
        window_min_size: Some(size(px(360.), px(240.))),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| cx.new(|cx| RemoteScreenView::new(device_name, target, window, cx)))
}

/// Sizes the window so `screen` fits without borders, within most of the display.
pub fn fit_window(window: WindowHandle<RemoteScreenView>, screen: ScreenSize, cx: &mut App) {
    window
        .update(cx, |_, window, cx| {
            let Some(display) = window.display(cx) else { return };
            let available = display.bounds().size;
            let limit = size(available.width * DISPLAY_SHARE, available.height * DISPLAY_SHARE);
            // The screen's pixels at 1:1 on this display, when they fit.
            let scale = window.scale_factor();
            let logical = ScreenSize { width: (screen.width as f32 / scale) as u32, height: (screen.height as f32 / scale) as u32 };
            window.resize(fit::window_size_for(logical, limit, view::TOOLBAR_HEIGHT));
        })
        .ok();
}
