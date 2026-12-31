//! The global shortcut that opens the live assistant bar from any app: Cmd+Shift+Space on the Mac, Ctrl+Shift+Space
//! on Windows, changeable with [`change`]. The OS delivers presses on its own thread; they are handed to the UI
//! thread through a channel.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui::{App, Global};

use super::shell::DevicesHooks;

const MODIFIERS: Modifiers = if cfg!(target_os = "macos") { Modifiers::SUPER } else { Modifiers::CONTROL };

pub fn default_hotkey() -> HotKey {
    HotKey::new(Some(MODIFIERS | Modifiers::SHIFT), Code::Space)
}

/// The registration, kept for the life of the app; dropping the manager would unregister the shortcut.
struct Registered {
    manager: GlobalHotKeyManager,
    current: HotKey,
    /// Id of the current shortcut, read on the OS thread that delivers presses.
    id: Arc<AtomicU32>,
}

impl Global for Registered {}

#[derive(Debug, thiserror::Error)]
pub enum ShortcutError {
    #[error("{0}")]
    System(#[from] global_hotkey::Error),
    #[error("the global shortcut was not installed")]
    NotInstalled,
}

/// Registers `hotkey` (the saved one, or [`default_hotkey`]) for the life of the app.
pub fn install(hotkey: HotKey, cx: &mut App) -> Result<(), ShortcutError> {
    let manager = GlobalHotKeyManager::new()?;
    manager.register(hotkey)?;
    let id = Arc::new(AtomicU32::new(hotkey.id()));
    let (tx, rx) = async_channel::unbounded::<()>();
    let pressed_id = id.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.id == pressed_id.load(Ordering::Relaxed) && event.state == HotKeyState::Pressed {
            tx.try_send(()).ok();
        }
    }));
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(DevicesHooks::toggle_assistant);
        }
    })
    .detach();
    cx.set_global(Registered { manager, current: hotkey, id });
    Ok(())
}

/// A shortcut shown in pictures without registering anything with the system.
#[cfg(feature = "window-pictures")]
struct ShownForPictures(HotKey);

#[cfg(feature = "window-pictures")]
impl Global for ShownForPictures {}

/// Makes [`current`] answer `hotkey` without registering it, for pictures of the controls that show it.
#[cfg(feature = "window-pictures")]
pub fn show_for_pictures(hotkey: HotKey, cx: &mut App) {
    cx.set_global(ShownForPictures(hotkey));
}

/// The shortcut that opens the assistant now.
pub fn current(cx: &App) -> Option<HotKey> {
    #[cfg(feature = "window-pictures")]
    if let Some(shown) = cx.try_global::<ShownForPictures>() {
        return Some(shown.0);
    }
    cx.try_global::<Registered>().map(|r| r.current)
}

/// Uses `hotkey` instead of the current shortcut. On failure (taken by another app) the old one stays.
pub fn change(cx: &mut App, hotkey: HotKey) -> Result<(), ShortcutError> {
    if !cx.has_global::<Registered>() {
        return Err(ShortcutError::NotInstalled);
    }
    let registered = cx.global_mut::<Registered>();
    registered.manager.register(hotkey)?;
    registered.manager.unregister(registered.current)?;
    registered.current = hotkey;
    registered.id.store(hotkey.id(), Ordering::Relaxed);
    Ok(())
}
