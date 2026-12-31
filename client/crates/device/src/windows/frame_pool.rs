//! Owned copies of captured frames. The receiver may keep a frame as long as it likes, while the GPU staging texture is
//! reused for the next one, so every frame is copied out once; a few buffers are recycled so that, in the usual case
//! where the receiver let go of the previous frame, only the changed rectangles are copied.

use std::sync::Arc;

use agenthub_core::screen::{Frame, Rect};

use super::geometry::PixelRect;
use crate::platform::CapturedFrame;

const BYTES_PER_PIXEL: usize = 4;
/// Buffers kept for reuse: the frame being filled, the receiver's newest one and one it is still encoding.
const KEPT_BUFFERS: usize = 3;

/// A frame as the capture has it, borrowed for the duration of one copy.
pub struct SourceFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bgra: &'a [u8],
    /// What changed since the previous source frame, inside the frame's bounds.
    pub changed: &'a [PixelRect],
}

#[derive(Debug)]
pub struct OwnedFrame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    dirty: Vec<Rect>,
}

impl OwnedFrame {
    fn stride(&self) -> usize {
        self.width as usize * BYTES_PER_PIXEL
    }

    fn fits(&self, source: &SourceFrame<'_>) -> bool {
        self.width == source.width && self.height == source.height
    }

    fn copy_rect(&mut self, source: &SourceFrame<'_>, rect: PixelRect) {
        let stride = self.stride();
        let start = rect.left as usize * BYTES_PER_PIXEL;
        let len = rect.width() as usize * BYTES_PER_PIXEL;
        for y in rect.top as usize..rect.bottom as usize {
            let from = y * source.stride + start;
            let to = y * stride + start;
            self.bgra[to..to + len].copy_from_slice(&source.bgra[from..from + len]);
        }
    }
}

impl CapturedFrame for OwnedFrame {
    fn frame(&self) -> Frame<'_> {
        Frame {
            width: self.width,
            height: self.height,
            stride: self.stride(),
            bgra: &self.bgra,
            dirty: Some(&self.dirty),
        }
    }
}

fn whole(source: &SourceFrame<'_>) -> PixelRect {
    PixelRect {
        left: 0,
        top: 0,
        right: source.width as i32,
        bottom: source.height as i32,
    }
}

fn wire_rect(rect: &PixelRect) -> Rect {
    // Changed rectangles were clipped to the frame, so none of these is negative.
    Rect::new(
        rect.left as u32,
        rect.top as u32,
        rect.width() as u32,
        rect.height() as u32,
    )
}

#[derive(Default)]
pub struct FramePool {
    /// `buffers[0]` is the frame handed out last when `first_is_latest`: the picture the next changes apply to.
    buffers: Vec<Arc<OwnedFrame>>,
    first_is_latest: bool,
}

fn is_free(buffer: &Arc<OwnedFrame>) -> bool {
    Arc::strong_count(buffer) == 1
}

impl FramePool {
    /// An owned copy of `source`, whose `dirty` rectangles are `source.changed`.
    pub fn copy(&mut self, source: &SourceFrame<'_>) -> Arc<OwnedFrame> {
        self.release_unneeded(source);
        let patch_latest = self.first_is_latest && is_free(&self.buffers[0]);
        let index = if patch_latest {
            0
        } else {
            self.free_or_new(source)
        };
        let frame = Arc::get_mut(&mut self.buffers[index]).expect("only free buffers are filled");
        if patch_latest {
            for &rect in source.changed {
                frame.copy_rect(source, rect);
            }
        } else {
            frame.copy_rect(source, whole(source));
        }
        frame.dirty.clear();
        frame.dirty.extend(source.changed.iter().map(wire_rect));
        self.buffers.swap(0, index);
        self.first_is_latest = true;
        Arc::clone(&self.buffers[0])
    }

    /// Lets go of free buffers that have another size or exceed [`KEPT_BUFFERS`], keeping the latest one first.
    fn release_unneeded(&mut self, source: &SourceFrame<'_>) {
        let latest = self
            .buffers
            .first()
            .filter(|_| self.first_is_latest)
            .map(Arc::as_ptr);
        let mut kept = 0;
        self.buffers.retain(|buffer| {
            if !is_free(buffer) {
                return true;
            }
            let keep = buffer.fits(source) && kept < KEPT_BUFFERS;
            kept += usize::from(keep);
            keep
        });
        self.first_is_latest = self
            .buffers
            .first()
            .is_some_and(|first| Some(Arc::as_ptr(first)) == latest && first.fits(source));
    }

    fn free_or_new(&mut self, source: &SourceFrame<'_>) -> usize {
        if let Some(index) = self
            .buffers
            .iter()
            .position(|buffer| is_free(buffer) && buffer.fits(source))
        {
            return index;
        }
        let len = source.width as usize * BYTES_PER_PIXEL * source.height as usize;
        self.buffers.push(Arc::new(OwnedFrame {
            width: source.width,
            height: source.height,
            bgra: vec![0; len],
            dirty: Vec::new(),
        }));
        self.buffers.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 4;
    const H: u32 = 3;
    /// Source rows padded by 8 bytes, as GPU textures often are.
    const SOURCE_STRIDE: usize = W as usize * 4 + 8;

    fn source_pixels(value: u8) -> Vec<u8> {
        vec![value; SOURCE_STRIDE * H as usize]
    }

    fn source<'a>(bgra: &'a [u8], changed: &'a [PixelRect]) -> SourceFrame<'a> {
        SourceFrame {
            width: W,
            height: H,
            stride: SOURCE_STRIDE,
            bgra,
            changed,
        }
    }

    fn pixel(frame: &OwnedFrame, x: u32, y: u32) -> u8 {
        let f = frame.frame();
        f.bgra[y as usize * f.stride + x as usize * 4]
    }

    const ALL: PixelRect = PixelRect {
        left: 0,
        top: 0,
        right: W as i32,
        bottom: H as i32,
    };
    const TOP_LEFT: PixelRect = PixelRect {
        left: 0,
        top: 0,
        right: 1,
        bottom: 1,
    };

    #[test]
    fn the_first_frame_is_copied_whole_without_the_row_padding() {
        let mut pool = FramePool::default();
        let pixels = source_pixels(7);
        let frame = pool.copy(&source(&pixels, &[ALL]));
        let view = frame.frame();
        assert_eq!(view.stride, W as usize * 4);
        assert!(view.bgra.iter().all(|&b| b == 7));
        assert_eq!(view.dirty, Some(&[Rect::new(0, 0, W, H)][..]));
    }

    #[test]
    fn a_released_frame_is_reused_and_only_its_changes_are_copied() {
        let mut pool = FramePool::default();
        let first = pool.copy(&source(&source_pixels(1), &[ALL]));
        let first_ptr = first.frame().bgra.as_ptr();
        drop(first);
        // Every source pixel is 2 now, but only the top-left one is reported as changed: the rest must stay 1,
        // which proves that nothing else was copied.
        let second = pool.copy(&source(&source_pixels(2), &[TOP_LEFT]));
        assert_eq!(second.frame().bgra.as_ptr(), first_ptr);
        assert_eq!(
            (
                pixel(&second, 0, 0),
                pixel(&second, 1, 0),
                pixel(&second, 3, 2)
            ),
            (2, 1, 1)
        );
        assert_eq!(second.frame().dirty, Some(&[Rect::new(0, 0, 1, 1)][..]));
    }

    #[test]
    fn a_frame_the_receiver_still_holds_is_never_written_and_the_next_one_is_complete() {
        let mut pool = FramePool::default();
        let held = pool.copy(&source(&source_pixels(1), &[ALL]));
        let next = pool.copy(&source(&source_pixels(2), &[TOP_LEFT]));
        assert!(held.frame().bgra.iter().all(|&b| b == 1));
        assert!(next.frame().bgra.iter().all(|&b| b == 2));
        assert_eq!(next.frame().dirty, Some(&[Rect::new(0, 0, 1, 1)][..]));
    }

    #[test]
    fn an_older_free_buffer_is_refreshed_whole_rather_than_patched() {
        let mut pool = FramePool::default();
        let a = pool.copy(&source(&source_pixels(1), &[ALL]));
        let b = pool.copy(&source(&source_pixels(2), &[ALL]));
        drop(a);
        // `b` is still held, so the pool reuses `a`'s buffer, which is two frames old.
        let c = pool.copy(&source(&source_pixels(3), &[TOP_LEFT]));
        assert!(c.frame().bgra.iter().all(|&b| b == 3));
        drop(b);
    }

    #[test]
    fn a_new_display_size_gets_new_buffers() {
        let mut pool = FramePool::default();
        drop(pool.copy(&source(&source_pixels(1), &[ALL])));
        let bigger = vec![5u8; 8 * 4 * 2];
        let changed = [PixelRect {
            left: 0,
            top: 0,
            right: 8,
            bottom: 2,
        }];
        let frame = pool.copy(&SourceFrame {
            width: 8,
            height: 2,
            stride: 32,
            bgra: &bigger,
            changed: &changed,
        });
        assert_eq!((frame.frame().width, frame.frame().height), (8, 2));
        assert!(frame.frame().bgra.iter().all(|&b| b == 5));
    }

    #[test]
    fn buffers_beyond_the_kept_number_are_released_once_unused_and_the_latest_is_still_patched() {
        let mut pool = FramePool::default();
        let held: Vec<_> = (0..5)
            .map(|i| pool.copy(&source(&source_pixels(i), &[ALL])))
            .collect();
        assert_eq!(pool.buffers.len(), 5);
        drop(held);
        let next = pool.copy(&source(&source_pixels(9), &[TOP_LEFT]));
        assert_eq!(pool.buffers.len(), KEPT_BUFFERS);
        // Patched onto the frame of value 4, the last one handed out.
        assert_eq!((pixel(&next, 0, 0), pixel(&next, 1, 0)), (9, 4));
    }
}
