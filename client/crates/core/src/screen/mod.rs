//! The screen codec of docs/DEVICES.md: a device sends only the rectangles that changed, each as a JPEG; a viewer
//! applies them to its copy of the screen.
pub(crate) mod decode;
mod encode;
pub(crate) mod wire;

pub use decode::{MAX_SCREEN_SIDE, ScreenImage, ScreenPatch, check_screen_size};
pub use encode::{DEFAULT_QUALITY, ScreenEncoder, TILE, encode_picture};
pub(crate) use encode::{fit_within, resize_bgra};
pub use wire::{PictureFrame, read_picture_frame, write_picture_frame};

/// A rectangle in pixels, origin top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> u32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> u32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// The part of `self` inside a `width` x `height` area.
    pub fn clamp_to(&self, width: u32, height: u32) -> Rect {
        let x = self.x.min(width);
        let y = self.y.min(height);
        Rect {
            x,
            y,
            w: self.right().min(width) - x,
            h: self.bottom().min(height) - y,
        }
    }

    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }
}

/// One captured screen in BGRA, 8 bits per channel. `dirty`: the rectangles the OS says changed since the previous
/// frame, when it knows (`None`: compare everything).
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from the start of one row to the next, at least `width * 4`.
    pub stride: usize,
    pub bgra: &'a [u8],
    pub dirty: Option<&'a [Rect]>,
}

impl Frame<'_> {
    pub(crate) fn row(&self, y: u32, x: u32, w: u32) -> &[u8] {
        let start = y as usize * self.stride + x as usize * 4;
        &self.bgra[start..start + w as usize * 4]
    }

    pub(crate) fn is_well_formed(&self) -> bool {
        let row_bytes = self.width as usize * 4;
        let needed = match self.height {
            0 => 0,
            h => self.stride * (h as usize - 1) + row_bytes,
        };
        self.stride >= row_bytes && self.bgra.len() >= needed
    }
}

/// A changed rectangle of the screen as a JPEG.
#[derive(Clone, PartialEq, Eq)]
pub struct EncodedRect {
    pub rect: Rect,
    pub jpeg: Vec<u8>,
}

impl std::fmt::Debug for EncodedRect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncodedRect({:?}, {} bytes)", self.rect, self.jpeg.len())
    }
}
