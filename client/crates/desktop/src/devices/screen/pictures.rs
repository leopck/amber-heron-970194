//! The remote screen as one gpui picture per tile. A change makes new pictures only for the tiles it touches, on a
//! background thread; the drawing thread then uploads just those and drops the pictures they replace.
use std::sync::Arc;

use agenthub_core::ScreenSize;
use agenthub_core::screen::ScreenPatch;
use gpui::RenderImage;
use image::{Frame, RgbaImage};

use super::tiles::{TileLayout, black_tile, patched_tile};

/// The pictures of every tile of a screen, row by row.
#[derive(Clone)]
pub struct TilePictures {
    layout: TileLayout,
    tiles: Vec<Arc<RenderImage>>,
}

/// New pictures for some tiles, made off the drawing thread by [`TilePictures::updated`].
pub struct TileUpdate {
    layout: TileLayout,
    replaced: Vec<(usize, Arc<RenderImage>)>,
}

impl TileUpdate {
    pub fn is_empty(&self) -> bool {
        self.replaced.is_empty()
    }
}

impl TilePictures {
    pub fn black(size: ScreenSize) -> Self {
        let layout = TileLayout { width: size.width, height: size.height };
        let tiles = (0..layout.count()).map(|index| picture(layout, index, black_tile(layout.rect(index)))).collect();
        Self { layout, tiles }
    }

    pub fn layout(&self) -> TileLayout {
        self.layout
    }

    pub fn tiles(&self) -> &[Arc<RenderImage>] {
        &self.tiles
    }

    /// The pictures of the tiles `patches` touch, on a screen of `size` (which may have changed: then every tile is
    /// new, starting from black).
    pub fn updated(&self, size: ScreenSize, patches: &[ScreenPatch]) -> TileUpdate {
        let layout = TileLayout { width: size.width, height: size.height };
        let resized = layout != self.layout;
        let touched = if resized { (0..layout.count()).collect() } else { layout.touched(patches.iter().map(|p| p.rect)) };
        let replaced = touched
            .into_iter()
            .map(|index| {
                let rect = layout.rect(index);
                let previous = match resized {
                    true => black_tile(rect),
                    false => self.tiles[index].as_bytes(0).map(<[u8]>::to_vec).unwrap_or_else(|| black_tile(rect)),
                };
                (index, picture(layout, index, patched_tile(&previous, rect, patches)))
            })
            .collect();
        TileUpdate { layout, replaced }
    }

    /// Puts `update` in place. Returns the pictures it replaced, for the caller to remove from the GPU.
    pub fn apply(&mut self, update: TileUpdate) -> Vec<Arc<RenderImage>> {
        if update.layout != self.layout {
            self.layout = update.layout;
            let mut fresh: Vec<Option<Arc<RenderImage>>> = vec![None; update.layout.count()];
            for (index, tile) in update.replaced {
                fresh[index] = Some(tile);
            }
            let fresh = fresh.into_iter().enumerate().map(|(index, tile)| {
                tile.unwrap_or_else(|| picture(update.layout, index, black_tile(update.layout.rect(index))))
            });
            return std::mem::replace(&mut self.tiles, fresh.collect());
        }
        update.replaced.into_iter().map(|(index, tile)| std::mem::replace(&mut self.tiles[index], tile)).collect()
    }
}

fn picture(layout: TileLayout, index: usize, bgra: Vec<u8>) -> Arc<RenderImage> {
    let rect = layout.rect(index);
    let buffer = RgbaImage::from_raw(rect.w, rect.h, bgra).expect("a tile's pixels match its rectangle");
    Arc::new(RenderImage::new([Frame::new(buffer)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agenthub_core::screen::Rect;

    const SIZE: ScreenSize = ScreenSize { width: 600, height: 300 };

    fn first_byte(pictures: &TilePictures, index: usize, x: usize, y: usize) -> u8 {
        let width = pictures.layout().rect(index).w as usize;
        pictures.tiles()[index].as_bytes(0).unwrap()[(y * width + x) * 4]
    }

    #[test]
    fn a_change_replaces_only_the_tiles_it_touches() {
        let mut pictures = TilePictures::black(SIZE);
        let before: Vec<_> = pictures.tiles().to_vec();
        let patch = ScreenPatch { rect: Rect::new(300, 10, 4, 4), bgra: vec![200; 64] };
        let update = pictures.updated(SIZE, &[patch]);
        let dropped = pictures.apply(update);
        assert_eq!(dropped.len(), 1);
        assert!(Arc::ptr_eq(&dropped[0], &before[1]));
        assert!(Arc::ptr_eq(&pictures.tiles()[0], &before[0]), "untouched tiles keep their uploaded picture");
        assert_eq!(first_byte(&pictures, 1, 300 - 256, 10), 200);
        assert_eq!(first_byte(&pictures, 1, 0, 0), 0);
    }

    #[test]
    fn a_resized_screen_gets_all_new_tiles() {
        let mut pictures = TilePictures::black(SIZE);
        let bigger = ScreenSize { width: 1000, height: 600 };
        let update = pictures.updated(bigger, &[ScreenPatch { rect: Rect::new(0, 0, 1, 1), bgra: vec![9; 4] }]);
        let dropped = pictures.apply(update);
        assert_eq!(dropped.len(), 6);
        assert_eq!(pictures.tiles().len(), 4 * 3);
        assert_eq!(first_byte(&pictures, 0, 0, 0), 9);
    }
}
