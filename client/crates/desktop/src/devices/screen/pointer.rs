//! Mouse buttons and the wheel, as the `down`/`up`/`wheel` input of docs/DEVICES.md.
use agenthub_core::MouseButton;
use gpui::{Pixels, ScrollDelta, px};

/// Window pixels one line of a wheel that scrolls by lines stands for.
const LINE_HEIGHT: Pixels = px(20.);

/// The device's button for a gpui button; back and forward are not passed on.
pub fn button(button: gpui::MouseButton) -> Option<MouseButton> {
    match button {
        gpui::MouseButton::Left => Some(MouseButton::Left),
        gpui::MouseButton::Middle => Some(MouseButton::Middle),
        gpui::MouseButton::Right => Some(MouseButton::Right),
        gpui::MouseButton::Navigate(_) => None,
    }
}

/// The wheel movement in pixels of the remote screen, as the web counts it: positive `dy` scrolls towards the end
/// of the content. `zoom` is window pixels per remote pixel, so a turn of the wheel moves the remote content as far
/// as it would move here.
pub fn wheel(delta: ScrollDelta, zoom: f32) -> (f64, f64) {
    let moved = delta.pixel_delta(LINE_HEIGHT);
    let zoom = f64::from(zoom.max(0.01));
    (-f64::from(f32::from(moved.x)) / zoom, -f64::from(f32::from(moved.y)) / zoom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn scrolling_towards_the_end_is_positive_on_the_wire_in_remote_pixels() {
        let (dx, dy) = wheel(ScrollDelta::Pixels(point(px(0.), px(-30.))), 0.5);
        assert_eq!((dx, dy), (0., 60.));
        let (_, by_lines) = wheel(ScrollDelta::Lines(point(0., -3.)), 1.);
        assert_eq!(by_lines, 60.);
    }

    #[test]
    fn back_and_forward_buttons_stay_here() {
        assert_eq!(button(gpui::MouseButton::Right), Some(MouseButton::Right));
        assert_eq!(button(gpui::MouseButton::Navigate(gpui::NavigationDirection::Back)), None);
    }
}
