//! The AgentHub mark of `web/public/favicon.svg` (a rounded square with a gradient and a white "A"), drawn into
//! RGBA pixels for the tray icon, so the app needs no image decoder or picture files for it.

/// Corners of the favicon's 32×32 square.
const VIEW: f32 = 32.0;
const CORNER_RADIUS: f32 = 9.0;
/// The "A": two legs meeting at the top, and the crossbar.
const STROKES: [((f32, f32), (f32, f32)); 3] = [((9.0, 21.5), (16.0, 8.0)), ((16.0, 8.0), (23.0, 21.5)), ((11.8, 17.0), (20.2, 17.0))];
const STROKE_WIDTH: f32 = 2.6;
const GRADIENT_FROM: [u8; 3] = [0x8b, 0x7b, 0xff];
const GRADIENT_TO: [u8; 3] = [0x3f, 0xd0, 0xc9];
const DOT: [u8; 3] = [0xef, 0x44, 0x44];
/// The part of the favicon a menu-bar glyph shows: the "A" with a little room around it.
const GLYPH_VIEW: (f32, f32, f32) = (6.0, 4.75, 20.0);

/// A square RGBA picture, `size` pixels a side, rows packed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub size: u32,
    pub rgba: Vec<u8>,
}

impl Pixels {
    #[cfg(test)]
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.size + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

/// The whole favicon in colour (Windows notification area); `unread_dot` adds a red dot in the top right corner.
pub fn color_mark(size: u32, unread_dot: bool) -> Pixels {
    paint(size, |px, py| color_pixel(px, py, size as f32, unread_dot))
}

/// Only the "A", black on transparent: a macOS template image, which the menu bar tints itself.
pub fn glyph(size: u32) -> Pixels {
    paint(size, |px, py| glyph_pixel(px, py, size as f32))
}

/// Calls `pixel` with the centre of every pixel, row by row.
fn paint(size: u32, pixel: impl Fn(f32, f32) -> [u8; 4]) -> Pixels {
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            rgba.extend_from_slice(&pixel(x as f32 + 0.5, y as f32 + 0.5));
        }
    }
    Pixels { size, rgba }
}

fn color_pixel(px: f32, py: f32, size: f32, dot: bool) -> [u8; 4] {
    let scale = size / VIEW;
    let (ux, uy) = (px / scale, py / scale);
    let square = coverage(-rounded_square_distance(ux, uy) * scale);
    let t = ((ux + uy) / (2.0 * VIEW)).clamp(0.0, 1.0);
    let mut color = lerp(GRADIENT_FROM, GRADIENT_TO, t);
    let stroke = coverage((STROKE_WIDTH / 2.0 - strokes_distance(ux, uy)) * scale);
    color = lerp(color, [255, 255, 255], stroke);
    let mut alpha = square;
    if dot {
        let (cx, cy, r) = (size * 0.78, size * 0.22, size * 0.2);
        let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
        let ring = coverage(r + 1.0 - d);
        let inner = coverage(r - d);
        color = lerp(lerp(color, [255, 255, 255], ring), DOT, inner);
        alpha = alpha.max(ring);
    }
    [color[0], color[1], color[2], to_byte(alpha)]
}

fn glyph_pixel(px: f32, py: f32, size: f32) -> [u8; 4] {
    let (left, top, span) = GLYPH_VIEW;
    let scale = size / span;
    let (ux, uy) = (left + px / scale, top + py / scale);
    let alpha = coverage((STROKE_WIDTH / 2.0 - strokes_distance(ux, uy)) * scale);
    [0, 0, 0, to_byte(alpha)]
}

/// How much of a pixel lies inside an edge `inside_px` pixels away (negative: outside).
fn coverage(inside_px: f32) -> f32 {
    (inside_px + 0.5).clamp(0.0, 1.0)
}

fn to_byte(value: f32) -> u8 {
    (value * 255.0).round() as u8
}

fn lerp(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// Signed distance to the favicon's rounded square, in view units (negative inside).
fn rounded_square_distance(x: f32, y: f32) -> f32 {
    let half = VIEW / 2.0;
    let qx = (x - half).abs() - (half - CORNER_RADIUS);
    let qy = (y - half).abs() - (half - CORNER_RADIUS);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - CORNER_RADIUS
}

fn strokes_distance(x: f32, y: f32) -> f32 {
    STROKES.iter().map(|&(a, b)| segment_distance((x, y), a, b)).fold(f32::INFINITY, f32::min)
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / (abx * abx + aby * aby)).clamp(0.0, 1.0);
    ((p.0 - a.0 - abx * t).powi(2) + (p.1 - a.1 - aby * t).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_mark_has_round_transparent_corners_and_a_white_a() {
        let icon = color_mark(32, false);
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        assert_eq!(icon.at(0, 0)[3], 0, "the corner is outside the rounded square");
        assert_eq!(icon.at(16, 2)[3], 255, "the top edge is inside");
        assert_eq!(icon.at(16, 17), [255, 255, 255, 255], "the crossbar is white");
        let top_left = icon.at(4, 4);
        let bottom_right = icon.at(27, 27);
        assert!(top_left[0] > bottom_right[0] && top_left[1] < bottom_right[1], "the gradient runs from violet to teal");
    }

    #[test]
    fn unread_dot_is_red_in_the_top_right_corner() {
        let plain = color_mark(32, false);
        let dotted = color_mark(32, true);
        assert_eq!(dotted.at(25, 7), [DOT[0], DOT[1], DOT[2], 255]);
        assert_eq!(plain.at(4, 28), dotted.at(4, 28), "the rest of the mark is unchanged");
    }

    #[test]
    fn glyph_is_black_with_only_the_a_opaque() {
        let picture = glyph(36);
        assert!(picture.rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]));
        assert_eq!(picture.at(0, 0)[3], 0);
        assert_eq!(picture.at(35, 35)[3], 0);
        let opaque = picture.rgba.chunks(4).filter(|p| p[3] == 255).count();
        assert!(opaque > 36 * 36 / 10 && opaque < 36 * 36 / 2, "the A covers part of the square: {opaque}");
    }
}
