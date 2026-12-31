use fast_image_resize as fir;
use jpeg_encoder::{ColorType, Encoder};
use rayon::prelude::*;

use super::{EncodedRect, Frame, Rect};
use crate::error::{Error, Result};
use crate::host::Picture;

/// Side of the square tiles the screen is compared in.
pub const TILE: u32 = 64;
pub const DEFAULT_QUALITY: u8 = 80;
/// Merged rectangles are at most this many tile rows high, so a fully changed screen is still encoded in parallel.
const MAX_MERGED_TILE_ROWS: u32 = 2;
/// The wire carries rectangles in u16.
const MAX_SIDE: u32 = u16::MAX as u32;

/// Turns captured frames into the rectangles that changed since the last encoded frame.
pub struct ScreenEncoder {
    quality: u8,
    width: u32,
    height: u32,
    /// The last encoded frame, rows packed. Empty until the first frame, and after [`ScreenEncoder::reset`].
    previous: Vec<u8>,
}

impl ScreenEncoder {
    pub fn new(quality: u8) -> Self {
        Self {
            quality: quality.clamp(1, 100),
            width: 0,
            height: 0,
            previous: Vec::new(),
        }
    }

    /// The next frame is sent whole (the viewer lost pictures, or a new viewer came).
    pub fn reset(&mut self) {
        self.previous.clear();
    }

    /// The rectangles that changed since the last encoded frame; `None` when nothing changed.
    pub fn encode(&mut self, frame: &Frame<'_>) -> Result<Option<Vec<EncodedRect>>> {
        check_frame(frame)?;
        let whole =
            self.previous.is_empty() || frame.width != self.width || frame.height != self.height;
        if whole {
            self.width = frame.width;
            self.height = frame.height;
            self.previous = vec![0; frame.width as usize * frame.height as usize * 4];
        }
        let grid = TileGrid::new(frame.width, frame.height);
        let changed = if whole {
            vec![true; grid.len()]
        } else {
            self.changed_tiles(frame, &grid)
        };
        let rects = merge_tiles(&grid, &changed);
        if rects.is_empty() {
            return Ok(None);
        }
        let quality = self.quality;
        let encoded: Result<Vec<EncodedRect>> = rects
            .par_iter()
            .map(|&rect| {
                Ok(EncodedRect {
                    rect,
                    jpeg: encode_rect(frame, rect, quality)?,
                })
            })
            .collect();
        let encoded = encoded?;
        for rect in &rects {
            self.remember(frame, rect);
        }
        Ok(Some(encoded))
    }

    fn changed_tiles(&self, frame: &Frame<'_>, grid: &TileGrid) -> Vec<bool> {
        let candidates = match frame.dirty {
            Some(dirty) => grid.tiles_touching(dirty),
            None => vec![true; grid.len()],
        };
        candidates
            .iter()
            .enumerate()
            .map(|(index, &candidate)| candidate && self.tile_differs(frame, grid.tile_rect(index)))
            .collect()
    }

    fn tile_differs(&self, frame: &Frame<'_>, tile: Rect) -> bool {
        (tile.y..tile.bottom())
            .any(|y| frame.row(y, tile.x, tile.w) != self.previous_row(y, tile.x, tile.w))
    }

    fn previous_row(&self, y: u32, x: u32, w: u32) -> &[u8] {
        let start = (y as usize * self.width as usize + x as usize) * 4;
        &self.previous[start..start + w as usize * 4]
    }

    fn remember(&mut self, frame: &Frame<'_>, rect: &Rect) {
        for y in rect.y..rect.bottom() {
            let start = (y as usize * self.width as usize + rect.x as usize) * 4;
            self.previous[start..start + rect.w as usize * 4]
                .copy_from_slice(frame.row(y, rect.x, rect.w));
        }
    }
}

fn check_frame(frame: &Frame<'_>) -> Result<()> {
    if frame.width == 0 || frame.height == 0 || frame.width > MAX_SIDE || frame.height > MAX_SIDE {
        return Err(Error::Image(format!(
            "a {}x{} screen cannot be sent",
            frame.width, frame.height
        )));
    }
    if !frame.is_well_formed() {
        return Err(Error::Image(
            "the frame's buffer is smaller than its size and stride say".into(),
        ));
    }
    Ok(())
}

struct TileGrid {
    width: u32,
    height: u32,
    columns: u32,
    rows: u32,
}

impl TileGrid {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            columns: width.div_ceil(TILE),
            rows: height.div_ceil(TILE),
        }
    }

    fn len(&self) -> usize {
        (self.columns * self.rows) as usize
    }

    fn tile_rect(&self, index: usize) -> Rect {
        let column = index as u32 % self.columns;
        let row = index as u32 / self.columns;
        Rect::new(column * TILE, row * TILE, TILE, TILE).clamp_to(self.width, self.height)
    }

    fn tiles_touching(&self, dirty: &[Rect]) -> Vec<bool> {
        let mut touched = vec![false; self.len()];
        for rect in dirty
            .iter()
            .map(|r| r.clamp_to(self.width, self.height))
            .filter(|r| !r.is_empty())
        {
            for row in rect.y / TILE..=(rect.bottom() - 1) / TILE {
                for column in rect.x / TILE..=(rect.right() - 1) / TILE {
                    touched[(row * self.columns + column) as usize] = true;
                }
            }
        }
        touched
    }
}

/// Changed tiles as few rectangles: runs within a tile row, then equal runs of neighbouring rows joined.
fn merge_tiles(grid: &TileGrid, changed: &[bool]) -> Vec<Rect> {
    let mut done: Vec<Rect> = Vec::new();
    // Runs of the previous tile row that may still grow downwards: (first column, last column, rect).
    let mut open: Vec<(u32, u32, Rect)> = Vec::new();
    for row in 0..grid.rows {
        let mut next_open = Vec::new();
        for (first, last) in
            runs(&changed[(row * grid.columns) as usize..((row + 1) * grid.columns) as usize])
        {
            let band = Rect::new(first * TILE, row * TILE, (last + 1 - first) * TILE, TILE)
                .clamp_to(grid.width, grid.height);
            let grown = open.iter().position(|&(f, l, r)| {
                f == first && l == last && r.h < MAX_MERGED_TILE_ROWS * TILE
            });
            match grown {
                Some(index) => {
                    let (_, _, rect) = open.swap_remove(index);
                    next_open.push((first, last, rect.union(&band)));
                }
                None => next_open.push((first, last, band)),
            }
        }
        done.extend(open.drain(..).map(|(_, _, rect)| rect));
        open = next_open;
    }
    done.extend(open.into_iter().map(|(_, _, rect)| rect));
    done
}

fn runs(flags: &[bool]) -> Vec<(u32, u32)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, &flag) in flags.iter().enumerate() {
        match (flag, start) {
            (true, None) => start = Some(index as u32),
            (false, Some(first)) => {
                runs.push((first, index as u32 - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(first) = start {
        runs.push((first, flags.len() as u32 - 1));
    }
    runs
}

fn encode_rect(frame: &Frame<'_>, rect: Rect, quality: u8) -> Result<Vec<u8>> {
    let mut pixels = Vec::with_capacity(rect.w as usize * rect.h as usize * 4);
    for y in rect.y..rect.bottom() {
        pixels.extend_from_slice(frame.row(y, rect.x, rect.w));
    }
    encode_jpeg(&pixels, rect.w, rect.h, quality)
}

fn encode_jpeg(bgra: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(bgra.len() / 10);
    Encoder::new(&mut out, quality)
        .encode(bgra, width as u16, height as u16, ColorType::Bgra)
        .map_err(|e| Error::Image(format!("JPEG encoding failed: {e}")))?;
    Ok(out)
}

/// A whole frame as one JPEG whose longest side is at most `edge` pixels: the picture of a call answer.
pub fn encode_picture(frame: &Frame<'_>, edge: u32, quality: u8) -> Result<Picture> {
    check_frame(frame)?;
    let packed = packed_rows(frame);
    let (width, height) = fit_within(frame.width, frame.height, edge.max(1));
    if (width, height) == (frame.width, frame.height) {
        return Ok(Picture {
            width,
            height,
            jpeg: encode_jpeg(&packed, width, height, quality)?,
        });
    }
    let scaled = resize_bgra(packed, frame.width, frame.height, width, height)?;
    Ok(Picture {
        width,
        height,
        jpeg: encode_jpeg(&scaled, width, height, quality)?,
    })
}

fn packed_rows(frame: &Frame<'_>) -> Vec<u8> {
    let mut packed = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
    for y in 0..frame.height {
        packed.extend_from_slice(frame.row(y, 0, frame.width));
    }
    packed
}

/// The largest size with the same aspect ratio whose longest side is at most `edge`.
pub(crate) fn fit_within(width: u32, height: u32, edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= edge {
        return (width, height);
    }
    let scale = edge as f64 / longest as f64;
    let scaled = |side: u32| ((side as f64 * scale).round() as u32).max(1);
    (scaled(width), scaled(height))
}

/// Resizes 4-channel 8-bit pixels; the channel order does not matter to the filter.
pub(crate) fn resize_bgra(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    to_width: u32,
    to_height: u32,
) -> Result<Vec<u8>> {
    let source = fir::images::Image::from_vec_u8(width, height, pixels, fir::PixelType::U8x4)
        .map_err(|e| Error::Image(format!("cannot scale the picture: {e}")))?;
    let mut target = fir::images::Image::new(to_width, to_height, fir::PixelType::U8x4);
    let options = fir::ResizeOptions::new()
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear));
    fir::Resizer::new()
        .resize(&source, &mut target, &options)
        .map_err(|e| Error::Image(format!("cannot scale the picture: {e}")))?;
    Ok(target.into_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pixels: &[u8], width: u32, height: u32) -> Frame<'_> {
        Frame {
            width,
            height,
            stride: width as usize * 4,
            bgra: pixels,
            dirty: None,
        }
    }

    #[test]
    fn merges_a_full_row_of_changed_tiles_into_one_rectangle() {
        let grid = TileGrid::new(256, 128);
        let mut changed = vec![false; grid.len()];
        changed[4..8].fill(true);
        assert_eq!(
            merge_tiles(&grid, &changed),
            vec![Rect::new(0, 64, 256, 64)]
        );
    }

    #[test]
    fn joins_equal_runs_of_neighbouring_rows_up_to_the_height_limit() {
        let grid = TileGrid::new(128, 64 * 3);
        let changed = vec![true; grid.len()];
        assert_eq!(
            merge_tiles(&grid, &changed),
            vec![Rect::new(0, 0, 128, 128), Rect::new(0, 128, 128, 64)]
        );
    }

    #[test]
    fn first_frame_is_whole_then_only_changes_then_nothing() {
        let (width, height) = (200, 130);
        let mut pixels = vec![30u8; width * height * 4];
        let mut encoder = ScreenEncoder::new(DEFAULT_QUALITY);
        let first = encoder
            .encode(&frame(&pixels, width as u32, height as u32))
            .unwrap()
            .unwrap();
        let area: u32 = first.iter().map(|r| r.rect.w * r.rect.h).sum();
        assert_eq!(area, (width * height) as u32);

        pixels[(70 * width + 150) * 4] = 255;
        let second = encoder
            .encode(&frame(&pixels, width as u32, height as u32))
            .unwrap()
            .unwrap();
        assert_eq!(
            second.iter().map(|r| r.rect).collect::<Vec<_>>(),
            vec![Rect::new(128, 64, 64, 64)]
        );

        assert!(
            encoder
                .encode(&frame(&pixels, width as u32, height as u32))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn looks_only_where_the_os_says_it_changed() {
        let (width, height) = (128u32, 64u32);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let mut encoder = ScreenEncoder::new(DEFAULT_QUALITY);
        encoder.encode(&frame(&pixels, width, height)).unwrap();
        pixels[0] = 9;
        pixels[(100 * 4) as usize] = 9;
        let dirty = [Rect::new(90, 0, 20, 5)];
        let only = encoder
            .encode(&Frame {
                dirty: Some(&dirty),
                ..frame(&pixels, width, height)
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            only.iter().map(|r| r.rect).collect::<Vec<_>>(),
            vec![Rect::new(64, 0, 64, 64)]
        );
    }

    #[test]
    fn refuses_a_buffer_smaller_than_the_frame() {
        let pixels = vec![0u8; 10];
        assert!(matches!(
            ScreenEncoder::new(80).encode(&frame(&pixels, 10, 10)),
            Err(Error::Image(_))
        ));
    }

    #[test]
    fn scales_a_picture_to_the_requested_edge() {
        let pixels = vec![128u8; 400 * 100 * 4];
        let picture = encode_picture(&frame(&pixels, 400, 100), 200, 80).unwrap();
        assert_eq!((picture.width, picture.height), (200, 50));
        assert_eq!(&picture.jpeg[..2], &[0xFF, 0xD8]);
    }
}
