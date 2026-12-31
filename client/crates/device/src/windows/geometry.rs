//! Arithmetic between the virtual desktop, its monitors and what `SendInput` takes. Every thread of this module runs
//! per-monitor DPI aware (v2), so all of these are physical pixels and no DPI scaling happens here.

/// A rectangle in virtual-desktop pixels; `right` and `bottom` are exclusive, as in a Win32 `RECT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// The part of `self` inside `bounds`, or `None` when they do not overlap.
    pub fn clipped_to(self, bounds: PixelRect) -> Option<PixelRect> {
        let clipped = PixelRect {
            left: self.left.max(bounds.left),
            top: self.top.max(bounds.top),
            right: self.right.min(bounds.right),
            bottom: self.bottom.min(bounds.bottom),
        };
        (!clipped.is_empty()).then_some(clipped)
    }
}

/// A stable number for a monitor from its name: the device interface name Windows keeps for the physical monitor
/// (the same after a restart or a resolution change), or its `\\.\DISPLAYn` name when it has none. 64-bit FNV-1a, so
/// the number is the same in every process and every run.
pub fn monitor_id_hash(name: &str) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    name.to_lowercase().bytes().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}

/// The largest value of `SendInput`'s normalised absolute mouse coordinates.
const NORMALIZED_SPAN: i64 = 65_536;

/// A virtual-desktop pixel as `SendInput` coordinates with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`, which span
/// the whole virtual desktop with 0..=65535 on each axis. Windows maps a normalised value `n` back to pixel
/// `floor(n * size / 65536)`, so this aims at the pixel's centre to land on it after that rounding.
pub fn normalized_point(x: i32, y: i32, desktop: PixelRect) -> (i32, i32) {
    (
        normalize(x - desktop.left, desktop.width()),
        normalize(y - desktop.top, desktop.height()),
    )
}

fn normalize(offset: i32, size: i32) -> i32 {
    let size = i64::from(size.max(1));
    let offset = i64::from(offset).clamp(0, size - 1);
    let centre = (2 * offset + 1) * NORMALIZED_SPAN / (2 * size);
    // The clamp makes the cast lossless: the value is at most 65535.
    centre.clamp(0, NORMALIZED_SPAN - 1) as i32
}

/// One notch of a mouse wheel, in the units of `MOUSEINPUT::mouseData`.
const WHEEL_DELTA: f64 = 120.0;
/// How many pixels a browser scrolls for one wheel notch; the web's wheel deltas are in pixels.
const PIXELS_PER_NOTCH: f64 = 100.0;

/// The `mouseData` for a vertical wheel event that scrolls `dy` pixels, positive meaning down as on the web. Windows
/// counts a forward (upward) turn as positive, hence the sign change. Fractions of a notch are kept: applications that
/// read high-resolution wheel data scroll smoothly, the others add them up to whole notches.
pub fn vertical_wheel_data(dy: i32) -> i32 {
    wheel_data(-f64::from(dy))
}

/// The `mouseData` for a horizontal wheel event that scrolls `dx` pixels, positive meaning right on both sides.
pub fn horizontal_wheel_data(dx: i32) -> i32 {
    wheel_data(f64::from(dx))
}

fn wheel_data(pixels: f64) -> i32 {
    let data = (pixels * WHEEL_DELTA / PIXELS_PER_NOTCH).round();
    // Saturating float-to-int cast: an absurd delta becomes the largest scroll instead of wrapping around.
    data as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
        PixelRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// What Windows does with a normalised coordinate, as documented for `MOUSEINPUT`.
    fn denormalize(n: i32, start: i32, size: i32) -> i32 {
        start + (i64::from(n) * i64::from(size) / NORMALIZED_SPAN) as i32
    }

    fn round_trip(x: i32, y: i32, desktop: PixelRect) -> (i32, i32) {
        let (nx, ny) = normalized_point(x, y, desktop);
        (
            denormalize(nx, desktop.left, desktop.width()),
            denormalize(ny, desktop.top, desktop.height()),
        )
    }

    #[test]
    fn every_pixel_of_a_1080p_desktop_survives_the_round_trip() {
        let desktop = rect(0, 0, 1920, 1080);
        for x in 0..1920 {
            assert_eq!(round_trip(x, x % 1080, desktop), (x, x % 1080));
        }
    }

    #[test]
    fn a_monitor_left_of_the_primary_one_has_negative_pixels_that_still_land_exactly() {
        // A 2560×1440 monitor left of a 1920×1080 primary one, aligned at the bottom.
        let desktop = rect(-2560, -360, 1920, 1080);
        for (x, y) in [
            (-2560, -360),
            (-1, 0),
            (0, 0),
            (1919, 1079),
            (-1280, 700),
            (960, 540),
        ] {
            assert_eq!(round_trip(x, y, desktop), (x, y));
        }
    }

    #[test]
    fn points_outside_the_desktop_are_pinned_to_its_edge() {
        let desktop = rect(0, 0, 1920, 1080);
        assert_eq!(round_trip(-50, 5000, desktop), (0, 1079));
        assert_eq!(
            normalized_point(i32::MAX, i32::MIN, desktop),
            normalized_point(1919, 0, desktop)
        );
    }

    #[test]
    fn a_wheel_turn_down_by_one_notch_is_minus_120() {
        assert_eq!(vertical_wheel_data(100), -120);
        assert_eq!(vertical_wheel_data(-300), 360);
        assert_eq!(horizontal_wheel_data(100), 120);
    }

    #[test]
    fn small_trackpad_deltas_are_kept_as_part_notches() {
        assert_eq!(vertical_wheel_data(3), -4);
        assert_eq!(vertical_wheel_data(0), 0);
    }

    #[test]
    fn huge_deltas_saturate_instead_of_wrapping() {
        assert_eq!(vertical_wheel_data(i32::MAX), i32::MIN);
        assert_eq!(horizontal_wheel_data(i32::MAX), i32::MAX);
    }

    #[test]
    fn a_monitor_keeps_its_number_and_two_monitors_get_different_ones() {
        let first =
            r"\\?\DISPLAY#DEL4123#5&1a2b3c4d&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let second =
            r"\\?\DISPLAY#DEL4123#5&1a2b3c4d&0&UID4354#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert_eq!(monitor_id_hash(first), monitor_id_hash(first));
        assert_ne!(
            monitor_id_hash(first),
            monitor_id_hash(second),
            "two equal monitors on different ports"
        );
        // Windows does not keep the case of these names stable between its APIs.
        assert_eq!(
            monitor_id_hash(first),
            monitor_id_hash(&first.to_uppercase())
        );
        assert_ne!(
            monitor_id_hash(r"\\.\DISPLAY1"),
            monitor_id_hash(r"\\.\DISPLAY2")
        );
        // The published FNV-1a 64-bit value for "a", so the number never changes with a library update.
        assert_eq!(monitor_id_hash("a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn clipping_keeps_only_the_overlap() {
        let screen = rect(0, 0, 100, 100);
        assert_eq!(
            rect(-10, 90, 20, 120).clipped_to(screen),
            Some(rect(0, 90, 20, 100))
        );
        assert_eq!(rect(100, 0, 120, 10).clipped_to(screen), None);
    }
}
