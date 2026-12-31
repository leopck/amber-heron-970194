//! Where a remote screen is drawn inside the window, and which remote pixel lies under a point of the window.
use agenthub_core::ScreenSize;
use gpui::{Bounds, Pixels, Point, Size, point, px, size};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    /// The whole screen inside the window, as large as it fits.
    #[default]
    Fit,
    /// One remote pixel on one pixel of this display. A larger screen pans with the pointer: the pointer at the
    /// window's right edge shows the remote screen's right edge.
    Actual,
}

/// The remote screen's place in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub bounds: Bounds<Pixels>,
    /// Window pixels per remote pixel.
    pub zoom: f32,
}

/// Places `screen` in `area`. `pointer` (in window coordinates) pans an [`Scale::Actual`] screen larger than the area;
/// `scale_factor` is the display's pixels per window pixel.
pub fn place(screen: ScreenSize, area: Bounds<Pixels>, scale: Scale, scale_factor: f32, pointer: Option<Point<Pixels>>) -> Placement {
    let (sw, sh) = (screen.width.max(1) as f32, screen.height.max(1) as f32);
    let (aw, ah) = (f32::from(area.size.width).max(1.), f32::from(area.size.height).max(1.));
    let zoom = match scale {
        Scale::Fit => (aw / sw).min(ah / sh),
        Scale::Actual => 1. / scale_factor.max(0.25),
    };
    let (w, h) = (sw * zoom, sh * zoom);
    let at = pointer.map(|p| (f32::from(p.x - area.origin.x), f32::from(p.y - area.origin.y)));
    let x = axis_origin(w, aw, at.map(|a| a.0));
    let y = axis_origin(h, ah, at.map(|a| a.1));
    Placement { bounds: Bounds { origin: area.origin + point(px(x), px(y)), size: size(px(w), px(h)) }, zoom }
}

/// Centred when the content fits; otherwise moved so the pointer's share of the area shows the same share of the
/// content.
fn axis_origin(content: f32, area: f32, pointer: Option<f32>) -> f32 {
    if content <= area {
        return ((area - content) / 2.).round();
    }
    let share = pointer.map_or(0.5, |p| (p / area).clamp(0., 1.));
    -((content - area) * share).round()
}

impl Placement {
    /// The remote pixel under `at`; `None` outside the screen.
    pub fn to_remote(&self, at: Point<Pixels>, screen: ScreenSize) -> Option<(i32, i32)> {
        self.bounds.contains(&at).then(|| self.to_remote_clamped(at, screen))
    }

    /// The remote pixel under `at`, or the nearest one on the screen's edge.
    pub fn to_remote_clamped(&self, at: Point<Pixels>, screen: ScreenSize) -> (i32, i32) {
        let x = f32::from(at.x - self.bounds.origin.x) / self.zoom;
        let y = f32::from(at.y - self.bounds.origin.y) / self.zoom;
        let max = |n: u32| n.saturating_sub(1) as f32;
        (x.floor().clamp(0., max(screen.width)) as i32, y.floor().clamp(0., max(screen.height)) as i32)
    }

    /// The window area of remote rectangle `x, y, w, h`.
    pub fn window_rect(&self, x: u32, y: u32, w: u32, h: u32) -> Bounds<Pixels> {
        Bounds {
            origin: self.bounds.origin + point(px(x as f32 * self.zoom), px(y as f32 * self.zoom)),
            size: size(px(w as f32 * self.zoom), px(h as f32 * self.zoom)),
        }
    }
}

/// The window size that shows `screen` at [`Scale::Fit`] without borders, at most `limit`.
pub fn window_size_for(screen: ScreenSize, limit: Size<Pixels>, toolbar: Pixels) -> Size<Pixels> {
    let area = size(limit.width, limit.height - toolbar);
    let zoom = (f32::from(area.width) / screen.width.max(1) as f32).min(f32::from(area.height) / screen.height.max(1) as f32).min(1.);
    size(px((screen.width as f32 * zoom).round()), px((screen.height as f32 * zoom).round()) + toolbar)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: ScreenSize = ScreenSize { width: 1920, height: 1080 };

    fn area(w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(0.), px(40.)), size: size(px(w), px(h)) }
    }

    #[test]
    fn fit_keeps_the_aspect_ratio_and_centres_the_screen() {
        let placed = place(SCREEN, area(960., 600.), Scale::Fit, 2., None);
        assert_eq!(placed.zoom, 0.5);
        assert_eq!(placed.bounds.origin, point(px(0.), px(40. + 30.)));
        assert_eq!(placed.bounds.size, size(px(960.), px(540.)));
        assert_eq!(placed.to_remote(point(px(480.), px(70. + 270.)), SCREEN), Some((960, 540)));
        assert_eq!(placed.to_remote(point(px(480.), px(50.)), SCREEN), None, "the border above the screen is not on it");
    }

    #[test]
    fn actual_size_shows_one_remote_pixel_per_display_pixel_and_pans_with_the_pointer() {
        let a = area(800., 500.);
        let at_left = place(SCREEN, a, Scale::Actual, 2., Some(point(px(0.), px(40.))));
        assert_eq!(at_left.zoom, 0.5);
        assert_eq!(at_left.bounds.size, size(px(960.), px(540.)));
        assert_eq!(at_left.bounds.origin, point(px(0.), px(40.)));
        let at_right = place(SCREEN, a, Scale::Actual, 2., Some(point(px(800.), px(540.))));
        assert_eq!(at_right.bounds.origin, point(px(-160.), px(0.)));
        assert_eq!(at_right.to_remote(point(px(799.), px(539.)), SCREEN), Some((1918, 1078)));
    }

    #[test]
    fn a_release_outside_the_screen_lands_on_its_nearest_edge() {
        let placed = place(SCREEN, area(960., 540.), Scale::Fit, 1., None);
        assert_eq!(placed.to_remote_clamped(point(px(-50.), px(10_000.)), SCREEN), (0, 1079));
    }

    #[test]
    fn the_first_window_shows_the_screen_without_borders_within_the_limit() {
        assert_eq!(window_size_for(SCREEN, size(px(1200.), px(900.)), px(40.)), size(px(1200.), px(675. + 40.)));
        let small = ScreenSize { width: 400, height: 300 };
        assert_eq!(window_size_for(small, size(px(1200.), px(900.)), px(40.)), size(px(400.), px(340.)));
    }
}
