//! Two coordinate spaces meet here. Screen pixels are what the wire uses: pixels of the shared display, origin at its
//! top left. OS units are what the operating system uses for input and elements across all displays: global points
//! on macOS (origin at the top left of the main display), virtual-desktop pixels on Windows.

/// A position in OS units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OsPoint {
    pub x: f64,
    pub y: f64,
}

/// A rectangle in OS units; `x`, `y` is its top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OsRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A position in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxPoint {
    pub x: i32,
    pub y: i32,
}

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PxRect {
    pub fn centre(&self) -> PxPoint {
        PxPoint {
            x: self.x + (self.w / 2) as i32,
            y: self.y + (self.h / 2) as i32,
        }
    }

    pub fn contains(&self, p: PxPoint) -> bool {
        p.x >= self.x
            && p.y >= self.y
            && p.x < self.x + self.w as i32
            && p.y < self.y + self.h as i32
    }

    pub fn area(&self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxSize {
    pub width: u32,
    pub height: u32,
}

/// Which display the system means, stable while it stays connected: two equal displays swapped as the main one
/// differ only in this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DisplayId(pub u64);

/// The display that is shared: which one, where it lies among all displays and how many of its pixels make one OS
/// unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub id: DisplayId,
    /// Its top left corner in OS units.
    pub origin: OsPoint,
    /// Its size in pixels, which is also the size of the captured frames.
    pub size: PxSize,
    /// Pixels per OS unit: 2 on a Retina display, 1 on Windows.
    pub scale: f64,
}

impl Display {
    /// The OS position of a screen pixel. Pixels outside the display are moved onto its nearest edge, so input
    /// never lands on another display.
    pub fn to_os(self, p: PxPoint) -> OsPoint {
        let x = p.x.clamp(0, self.size.width.saturating_sub(1) as i32);
        let y = p.y.clamp(0, self.size.height.saturating_sub(1) as i32);
        OsPoint {
            x: self.origin.x + f64::from(x) / self.scale,
            y: self.origin.y + f64::from(y) / self.scale,
        }
    }

    /// The part of `r` that lies on this display, in screen pixels; `None` when nothing of it does.
    pub fn rect_to_px(&self, r: OsRect) -> Option<PxRect> {
        let left = ((r.x - self.origin.x) * self.scale).round().max(0.0);
        let top = ((r.y - self.origin.y) * self.scale).round().max(0.0);
        let right = ((r.x + r.w - self.origin.x) * self.scale)
            .round()
            .min(f64::from(self.size.width));
        let bottom = ((r.y + r.h - self.origin.y) * self.scale)
            .round()
            .min(f64::from(self.size.height));
        if right <= left || bottom <= top {
            return None;
        }
        Some(PxRect {
            x: left as i32,
            y: top as i32,
            w: (right - left) as u32,
            h: (bottom - top) as u32,
        })
    }

    pub fn rect_to_os(&self, r: PxRect) -> OsRect {
        OsRect {
            x: self.origin.x + f64::from(r.x) / self.scale,
            y: self.origin.y + f64::from(r.y) / self.scale,
            w: f64::from(r.w) / self.scale,
            h: f64::from(r.h) / self.scale,
        }
    }

    /// This display's area in OS units.
    pub fn os_bounds(&self) -> OsRect {
        self.rect_to_os(PxRect {
            x: 0,
            y: 0,
            w: self.size.width,
            h: self.size.height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RETINA_MAIN: Display = Display {
        id: DisplayId(1),
        origin: OsPoint { x: 0.0, y: 0.0 },
        size: PxSize {
            width: 2880,
            height: 1800,
        },
        scale: 2.0,
    };
    /// A plain monitor to the left of the main display and a bit higher.
    const LEFT_MONITOR: Display = Display {
        id: DisplayId(1),
        origin: OsPoint {
            x: -1920.0,
            y: -200.0,
        },
        size: PxSize {
            width: 1920,
            height: 1080,
        },
        scale: 1.0,
    };
    /// A Retina monitor above the main display.
    const ABOVE_RETINA: Display = Display {
        id: DisplayId(1),
        origin: OsPoint {
            x: 100.0,
            y: -1117.0,
        },
        size: PxSize {
            width: 3456,
            height: 2234,
        },
        scale: 2.0,
    };

    #[test]
    fn retina_pixels_become_half_as_many_points() {
        assert_eq!(
            RETINA_MAIN.to_os(PxPoint { x: 1000, y: 601 }),
            OsPoint { x: 500.0, y: 300.5 }
        );
    }

    #[test]
    fn pixels_on_a_secondary_display_include_its_origin() {
        assert_eq!(
            LEFT_MONITOR.to_os(PxPoint { x: 10, y: 20 }),
            OsPoint {
                x: -1910.0,
                y: -180.0
            }
        );
        assert_eq!(
            ABOVE_RETINA.to_os(PxPoint { x: 200, y: 34 }),
            OsPoint {
                x: 200.0,
                y: -1100.0
            }
        );
    }

    #[test]
    fn pixels_outside_the_display_stay_on_its_edge() {
        assert_eq!(
            RETINA_MAIN.to_os(PxPoint { x: -50, y: 5000 }),
            OsPoint { x: 0.0, y: 899.5 }
        );
        assert_eq!(
            LEFT_MONITOR.to_os(PxPoint { x: 4000, y: -1 }),
            OsPoint { x: -1.0, y: -200.0 }
        );
    }

    #[test]
    fn element_points_become_pixels_of_the_shared_display() {
        let button = OsRect {
            x: 100.0,
            y: 50.0,
            w: 60.0,
            h: 20.5,
        };
        assert_eq!(
            RETINA_MAIN.rect_to_px(button),
            Some(PxRect {
                x: 200,
                y: 100,
                w: 120,
                h: 41
            })
        );
        assert_eq!(
            ABOVE_RETINA.rect_to_px(OsRect {
                x: 150.0,
                y: -1000.0,
                w: 10.0,
                h: 10.0
            }),
            Some(PxRect {
                x: 100,
                y: 234,
                w: 20,
                h: 20
            })
        );
    }

    #[test]
    fn elements_on_another_display_are_left_out() {
        let on_left_monitor = OsRect {
            x: -800.0,
            y: 100.0,
            w: 50.0,
            h: 20.0,
        };
        assert_eq!(RETINA_MAIN.rect_to_px(on_left_monitor), None);
        assert!(LEFT_MONITOR.rect_to_px(on_left_monitor).is_some());
    }

    #[test]
    fn an_element_across_two_displays_is_cut_at_the_edge() {
        let across = OsRect {
            x: -20.0,
            y: 10.0,
            w: 50.0,
            h: 10.0,
        };
        assert_eq!(
            RETINA_MAIN.rect_to_px(across),
            Some(PxRect {
                x: 0,
                y: 20,
                w: 60,
                h: 20
            })
        );
        assert_eq!(
            LEFT_MONITOR.rect_to_px(across),
            Some(PxRect {
                x: 1900,
                y: 210,
                w: 20,
                h: 10
            })
        );
    }

    #[test]
    fn pixel_rects_round_trip_through_os_units() {
        let r = PxRect {
            x: 200,
            y: 100,
            w: 120,
            h: 40,
        };
        assert_eq!(ABOVE_RETINA.rect_to_px(ABOVE_RETINA.rect_to_os(r)), Some(r));
        assert_eq!(LEFT_MONITOR.rect_to_px(LEFT_MONITOR.rect_to_os(r)), Some(r));
    }
}
