//! The global shortcut that opens the live assistant bar from any app: Cmd+Shift+Space on the Mac, Ctrl+Shift+Space
//! on Windows. The OS delivers presses on its own thread; they are handed to the UI thread through a channel.

use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui::{App, Global};

use super::shell::DevicesHooks;

const MODIFIERS: Modifiers = if cfg!(target_os = "macos") { Modifiers::SUPER } else { Modifiers::CONTROL };

/// Keeps the registration alive for the life of the app.
struct Registered(#[expect(dead_code, reason = "dropping the manager would unregister the shortcut")] GlobalHotKeyManager);

impl Global for Registered {}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ShortcutError(#[from] global_hotkey::Error);

pub fn install(cx: &mut App) -> Result<(), ShortcutError> {
    let manager = GlobalHotKeyManager::new()?;
    let hotkey = HotKey::new(Some(MODIFIERS | Modifiers::SHIFT), Code::Space);
    manager.register(hotkey)?;
    let (tx, rx) = async_channel::unbounded::<()>();
    let id = hotkey.id();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.id == id && event.state == HotKeyState::Pressed {
            tx.try_send(()).ok();
        }
    }));
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(DevicesHooks::toggle_assistant);
        }
    })
    .detach();
    cx.set_global(Registered(manager));
    Ok(())
}
