//! Where two pictures of the screen differ, when one comes from the capture's stream and the other was taken apart
//! from it: such a picture differs from the stream's by small rounding everywhere, which must not count as a change.
use agenthub_core::screen::{Frame, Rect, TILE};

/// Channels that differ by at most this much count as equal. Real changes on a screen (text, controls, colours)
/// differ by far more at some pixel.
const TOLERANCE: u8 = 16;

/// The tiles of [`TILE`] pixels in which `new` differs from `old`; the whole of `new` when the sizes differ.
pub(crate) fn changed_tiles(old: &Frame<'_>, new: &Frame<'_>) -> Vec<Rect> {
    if (old.width, old.height) != (new.width, new.height) {
        return vec![Rect::new(0, 0, new.width, new.height)];
    }
    let columns = new.width.div_ceil(TILE);
    let rows = new.height.div_ceil(TILE);
    (0..rows)
        .flat_map(|row| (0..columns).map(move |column| tile(column, row, new)))
        .filter(|&rect| differs_in(old, new, rect))
        .collect()
}

fn tile(column: u32, row: u32, frame: &Frame<'_>) -> Rect {
    let (x, y) = (column * TILE, row * TILE);
    Rect::new(x, y, TILE.min(frame.width - x), TILE.min(frame.height - y))
}

fn differs_in(old: &Frame<'_>, new: &Frame<'_>, rect: Rect) -> bool {
    let start = rect.x as usize * 4;
    let end = start + rect.w as usize * 4;
    (rect.y..rect.y + rect.h).any(|y| {
        let old_row = &old.bgra[y as usize * old.stride..][start..end];
        let new_row = &new.bgra[y as usize * new.stride..][start..end];
        old_row
            .iter()
            .zip(new_row)
            .any(|(a, b)| a.abs_diff(*b) > TOLERANCE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: u32 = 100;
    const HEIGHT: u32 = 70;

    fn frame(bgra: &[u8]) -> Frame<'_> {
        Frame {
            width: WIDTH,
            height: HEIGHT,
            stride: WIDTH as usize * 4,
            bgra,
            dirty: None,
        }
    }

    fn set_pixel(bgra: &mut [u8], x: u32, y: u32, value: u8) {
        let at = (y * WIDTH + x) as usize * 4;
        bgra[at..at + 4].fill(value);
    }

    #[test]
    fn small_rounding_everywhere_is_no_change() {
        let old = vec![100; (WIDTH * HEIGHT * 4) as usize];
        let new = vec![100 + TOLERANCE; old.len()];
        assert_eq!(changed_tiles(&frame(&old), &frame(&new)), vec![]);
    }

    #[test]
    fn one_changed_pixel_marks_its_tile_clipped_to_the_frame() {
        let old = vec![100; (WIDTH * HEIGHT * 4) as usize];
        let mut new = old.clone();
        set_pixel(&mut new, 70, 65, 200);
        assert_eq!(
            changed_tiles(&frame(&old), &frame(&new)),
            vec![Rect::new(64, 64, 36, 6)]
        );
    }

    #[test]
    fn a_picture_of_another_size_changed_everywhere() {
        let old = vec![100; (WIDTH * HEIGHT * 4) as usize];
        let new = vec![100; 50 * 50 * 4];
        let smaller = Frame {
            width: 50,
            height: 50,
            stride: 200,
            bgra: &new,
            dirty: None,
        };
        assert_eq!(
            changed_tiles(&frame(&old), &smaller),
            vec![Rect::new(0, 0, 50, 50)]
        );
    }
}
