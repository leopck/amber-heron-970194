//! Where a remote screen's pixels come from: core's [`RemoteScreen`] in the app, a synthetic screen in the
//! benchmark and the window pictures.
use agenthub_core::screen::ScreenPatch;
use agenthub_core::{InputEvent, RemoteScreen, ScreenSize};

pub trait ScreenSource: Send + Sync + 'static {
    fn size(&self) -> ScreenSize;
    /// Input is passed on.
    fn control(&self) -> bool;
    /// The pixels that changed since the last call. Called on a background thread.
    fn take_changes(&self) -> Vec<ScreenPatch>;
    /// The changes taken are on the display: the device may send more.
    fn presented(&self);
    fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()>;
    fn close(&self);
}

impl ScreenSource for RemoteScreen {
    fn size(&self) -> ScreenSize {
        RemoteScreen::size(self)
    }

    fn control(&self) -> bool {
        RemoteScreen::control(self)
    }

    fn take_changes(&self) -> Vec<ScreenPatch> {
        RemoteScreen::take_changes(self)
    }

    fn presented(&self) {
        RemoteScreen::presented(self);
    }

    fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()> {
        RemoteScreen::input(self, events)
    }

    fn close(&self) {
        RemoteScreen::close(self);
    }
}
