//! A remote screen cut into square tiles, so a change uploads only the tiles it touches to the GPU. Each tile is its
//! own picture; a changed tile is a new picture made from the old one with the changed pixels copied in.
use agenthub_core::screen::{Rect, ScreenPatch};

/// Edge of a tile in screen pixels: 1080p is 8 × 5 tiles of 256 KiB each.
pub const TILE_EDGE: u32 = 256;

const BYTES_PER_PIXEL: usize = 4;

/// How a `width` × `height` screen is cut into tiles, row by row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileLayout {
    pub width: u32,
    pub height: u32,
}

impl TileLayout {
    pub fn columns(&self) -> u32 {
        self.width.div_ceil(TILE_EDGE)
    }

    pub fn rows(&self) -> u32 {
        self.height.div_ceil(TILE_EDGE)
    }

    pub fn count(&self) -> usize {
        self.columns() as usize * self.rows() as usize
    }

    /// The screen area of tile `index`; tiles on the right and bottom edges may be smaller.
    pub fn rect(&self, index: usize) -> Rect {
        let columns = self.columns() as usize;
        let x = (index % columns) as u32 * TILE_EDGE;
        let y = (index / columns) as u32 * TILE_EDGE;
        Rect::new(x, y, TILE_EDGE, TILE_EDGE).clamp_to(self.width, self.height)
    }

    /// The tiles any of `rects` touches, each once, in ascending order.
    pub fn touched(&self, rects: impl IntoIterator<Item = Rect>) -> Vec<usize> {
        let columns = self.columns();
        let mut touched = vec![false; self.count()];
        for rect in rects {
            let rect = rect.clamp_to(self.width, self.height);
            if rect.is_empty() {
                continue;
            }
            for row in rect.y / TILE_EDGE..rect.bottom().div_ceil(TILE_EDGE) {
                for column in rect.x / TILE_EDGE..rect.right().div_ceil(TILE_EDGE) {
                    touched[(row * columns + column) as usize] = true;
                }
            }
        }
        touched.iter().enumerate().filter_map(|(index, &t)| t.then_some(index)).collect()
    }
}

/// A black, opaque tile of `rect`'s size, BGRA rows packed.
pub fn black_tile(rect: Rect) -> Vec<u8> {
    let mut pixels = vec![0u8; rect.w as usize * rect.h as usize * BYTES_PER_PIXEL];
    pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0.iter_mut().for_each(|pixel| pixel[3] = 255);
    pixels
}

/// The tile at `tile` after `patches`: `previous` (its pixels before) with every overlapping part of a patch copied
/// in, later patches over earlier ones.
pub fn patched_tile(previous: &[u8], tile: Rect, patches: &[ScreenPatch]) -> Vec<u8> {
    let mut pixels = previous.to_vec();
    for patch in patches {
        copy_overlap(&mut pixels, tile, patch);
    }
    pixels
}

fn copy_overlap(pixels: &mut [u8], tile: Rect, patch: &ScreenPatch) {
    let Some(overlap) = intersection(tile, patch.rect) else { return };
    let row_bytes = overlap.w as usize * BYTES_PER_PIXEL;
    for y in overlap.y..overlap.bottom() {
        let from = ((y - patch.rect.y) as usize * patch.rect.w as usize + (overlap.x - patch.rect.x) as usize) * BYTES_PER_PIXEL;
        let to = ((y - tile.y) as usize * tile.w as usize + (overlap.x - tile.x) as usize) * BYTES_PER_PIXEL;
        pixels[to..to + row_bytes].copy_from_slice(&patch.bgra[from..from + row_bytes]);
    }
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(rect: Rect, value: u8) -> ScreenPatch {
        ScreenPatch { rect, bgra: vec![value; rect.w as usize * rect.h as usize * BYTES_PER_PIXEL] }
    }

    #[test]
    fn a_1080p_screen_is_eight_by_five_tiles_with_short_bottom_tiles() {
        let layout = TileLayout { width: 1920, height: 1080 };
        assert_eq!((layout.columns(), layout.rows(), layout.count()), (8, 5, 40));
        assert_eq!(layout.rect(0), Rect::new(0, 0, 256, 256));
        assert_eq!(layout.rect(39), Rect::new(1792, 1024, 128, 56));
    }

    #[test]
    fn a_change_across_a_tile_corner_touches_the_four_tiles_around_it() {
        let layout = TileLayout { width: 1920, height: 1080 };
        assert_eq!(layout.touched([Rect::new(250, 250, 10, 10)]), vec![0, 1, 8, 9]);
        assert_eq!(layout.touched([Rect::new(0, 0, 256, 256), Rect::new(10, 10, 5, 5)]), vec![0]);
        assert_eq!(layout.touched([Rect::new(1900, 1070, 500, 500)]), vec![39]);
        assert!(layout.touched([Rect::new(5000, 5000, 5, 5)]).is_empty());
    }

    #[test]
    fn a_patch_lands_only_on_its_part_of_each_tile() {
        let layout = TileLayout { width: 512, height: 256 };
        let patch = solid(Rect::new(250, 100, 10, 2), 7);
        let left = patched_tile(&black_tile(layout.rect(0)), layout.rect(0), std::slice::from_ref(&patch));
        let right = patched_tile(&black_tile(layout.rect(1)), layout.rect(1), std::slice::from_ref(&patch));
        let pixel = |tile: &[u8], x: usize, y: usize| tile[(y * 256 + x) * 4];
        assert_eq!(pixel(&left, 250, 100), 7);
        assert_eq!(pixel(&left, 255, 101), 7);
        assert_eq!(pixel(&left, 249, 100), 0);
        assert_eq!(pixel(&left, 250, 102), 0);
        assert_eq!(pixel(&right, 0, 100), 7);
        assert_eq!(pixel(&right, 3, 101), 7);
        assert_eq!(pixel(&right, 4, 100), 0);
    }

    #[test]
    fn later_patches_win_over_earlier_ones() {
        let tile = Rect::new(0, 0, 4, 4);
        let pixels = patched_tile(&black_tile(tile), tile, &[solid(Rect::new(0, 0, 4, 4), 1), solid(Rect::new(1, 1, 1, 1), 9)]);
        assert_eq!(pixels[(4 + 1) * 4], 9);
        assert_eq!(pixels[0], 1);
    }
}
