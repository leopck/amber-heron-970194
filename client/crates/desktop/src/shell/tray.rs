//! The menu-bar icon on the Mac and the notification-area icon on Windows: the unread count, and a menu to open the
//! window, start the assistant, stop sharing this computer and quit. The icon stays while the window is closed.

use gpui::{App, AsyncApp, Global};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
};

use super::icon;

/// Menu-bar glyph: 18 points tall at 2 pixels per point.
const GLYPH_PIXELS: u32 = 36;
const GLYPH_SCALE: f64 = 2.0;
/// Notification-area icon; Windows scales it to the display (16 pixels at 100 %).
const COLOR_PIXELS: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Assistant,
    StopSharing,
    Quit,
}

impl TrayAction {
    const ALL: [TrayAction; 4] = [TrayAction::Open, TrayAction::Assistant, TrayAction::StopSharing, TrayAction::Quit];

    fn id(self) -> &'static str {
        match self {
            TrayAction::Open => "open",
            TrayAction::Assistant => "assistant",
            TrayAction::StopSharing => "stop-sharing",
            TrayAction::Quit => "quit",
        }
    }

    fn label(self) -> &'static str {
        match self {
            TrayAction::Open => "Open AgentHub",
            TrayAction::Assistant => "Assistant",
            TrayAction::StopSharing => "Stop Sharing This Computer",
            TrayAction::Quit => "Quit AgentHub",
        }
    }

    fn from_id(id: &MenuId) -> Option<Self> {
        Self::ALL.into_iter().find(|action| id == action.id())
    }
}

/// What the icon shows next to or on the mark.
pub fn unread_label(unread: u32) -> Option<String> {
    match unread {
        0 => None,
        1..=99 => Some(unread.to_string()),
        _ => Some("99+".to_owned()),
    }
}

pub fn tooltip(unread: u32) -> String {
    match unread {
        0 => "AgentHub".to_owned(),
        1 => "AgentHub: 1 unread notification".to_owned(),
        n => format!("AgentHub: {n} unread notifications"),
    }
}

struct Tray {
    icon: TrayIcon,
    shown_unread: u32,
}

impl Global for Tray {}

#[derive(Debug, thiserror::Error)]
pub enum TrayError {
    #[error("building the menu: {0}")]
    Menu(#[from] tray_icon::menu::Error),
    #[error("the icon picture: {0}")]
    Icon(#[from] tray_icon::BadIcon),
    #[error("showing the icon: {0}")]
    Show(#[from] tray_icon::Error),
}

/// Shows the icon and hands its menu choices and clicks to `on_action` on the UI thread.
pub fn install(on_action: fn(TrayAction, &mut App), cx: &mut App) -> Result<(), TrayError> {
    let builder = with_mark(TrayIconBuilder::new().with_menu(Box::new(menu()?)).with_tooltip(tooltip(0)))?;
    // Windows: a left click opens the window and a right click shows the menu; the Mac shows the menu on a click.
    let icon = builder.with_menu_on_left_click(cfg!(target_os = "macos")).build()?;
    let (sender, receiver) = async_channel::unbounded::<TrayAction>();
    let menu_sender = sender.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        if let Some(action) = TrayAction::from_id(&event.id) {
            let _ = menu_sender.try_send(action);
        }
    })));
    // Moves over the icon are reported too; only a finished left click wakes the UI thread.
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            let _ = sender.try_send(TrayAction::Open);
        }
    }));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(action) = receiver.recv().await {
            cx.update(|cx| on_action(action, cx));
        }
    })
    .detach();
    cx.set_global(Tray { icon, shown_unread: 0 });
    Ok(())
}

/// Shows `unread` on the icon: as a number next to the menu-bar glyph on the Mac, as a red dot and in the tooltip
/// on Windows.
pub fn show_unread(unread: u32, cx: &mut App) {
    let Some(tray) = cx.try_global::<Tray>() else { return };
    if tray.shown_unread == unread {
        return;
    }
    let icon = &tray.icon;
    if let Err(e) = icon.set_tooltip(Some(tooltip(unread))) {
        log::error!("updating the tray tooltip: {e}");
    }
    if cfg!(target_os = "macos") {
        icon.set_title(unread_label(unread));
    } else if (tray.shown_unread == 0) != (unread == 0) {
        match mark_icon(unread > 0) {
            Ok(picture) => {
                if let Err(e) = icon.set_icon(Some(picture)) {
                    log::error!("updating the tray icon: {e}");
                }
            }
            Err(e) => log::error!("drawing the tray icon: {e}"),
        }
    }
    cx.global_mut::<Tray>().shown_unread = unread;
}

/// Whether the icon is in the menu bar or notification area now, as the system reports it (for the live test).
#[cfg(debug_assertions)]
pub fn is_shown(cx: &App) -> bool {
    let Some(tray) = cx.try_global::<Tray>() else { return false };
    #[cfg(target_os = "macos")]
    {
        tray.icon.ns_status_item().is_some_and(|item| item.isVisible())
    }
    #[cfg(not(target_os = "macos"))]
    {
        tray.icon.rect().is_some()
    }
}

fn menu() -> Result<Menu, tray_icon::menu::Error> {
    let item = |action: TrayAction| MenuItem::with_id(action.id(), action.label(), true, None);
    let (open, assistant, stop, quit) =
        (item(TrayAction::Open), item(TrayAction::Assistant), item(TrayAction::StopSharing), item(TrayAction::Quit));
    let (first, second) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
    Menu::with_items(&[&open, &assistant, &first, &stop, &second, &quit])
}

/// The Mac's menu bar tints a template image itself, for light and dark menu bars.
#[cfg(target_os = "macos")]
fn with_mark(builder: TrayIconBuilder) -> Result<TrayIconBuilder, tray_icon::BadIcon> {
    Ok(builder.with_icon_templated(mark_icon(false)?))
}

#[cfg(not(target_os = "macos"))]
fn with_mark(builder: TrayIconBuilder) -> Result<TrayIconBuilder, tray_icon::BadIcon> {
    Ok(builder.with_icon(mark_icon(false)?))
}

fn mark_icon(unread_dot: bool) -> Result<Icon, tray_icon::BadIcon> {
    if cfg!(target_os = "macos") {
        let picture = icon::glyph(GLYPH_PIXELS);
        Icon::from_rgba_with_scale(picture.rgba, picture.size, picture.size, GLYPH_SCALE)
    } else {
        let picture = icon::color_mark(COLOR_PIXELS, unread_dot);
        Icon::from_rgba(picture.rgba, picture.size, picture.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_item_maps_back_to_its_action() {
        for action in TrayAction::ALL {
            assert_eq!(TrayAction::from_id(&MenuId::new(action.id())), Some(action));
        }
        assert_eq!(TrayAction::from_id(&MenuId::new("something-else")), None);
    }

    #[test]
    fn the_count_is_hidden_at_zero_and_capped_at_99() {
        assert_eq!(unread_label(0), None);
        assert_eq!(unread_label(7).as_deref(), Some("7"));
        assert_eq!(unread_label(100).as_deref(), Some("99+"));
        assert_eq!(tooltip(0), "AgentHub");
        assert_eq!(tooltip(1), "AgentHub: 1 unread notification");
        assert_eq!(tooltip(3), "AgentHub: 3 unread notifications");
    }
}
