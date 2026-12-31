//! A made-up remote screen for the window pictures and the latency benchmark. It goes through the same codec as a
//! real one: each frame is encoded as changed JPEG rectangles (the device's side) and decoded into a screen image (the
//! viewer's side, as core does), so only the network is left out.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use agenthub_core::screen::{DEFAULT_QUALITY, EncodedRect, Frame, Rect, ScreenEncoder, ScreenImage, ScreenPatch};
use agenthub_core::{InputEvent, ScreenSize};

use super::source::ScreenSource;

pub struct SyntheticScreen {
    size: ScreenSize,
    control: bool,
    image: Mutex<ScreenImage>,
    changed: Mutex<Vec<Rect>>,
    /// Pictures decoded so far: the sequence number of the newest.
    decoded: AtomicU64,
    /// The newest picture the view acknowledged, as core's `ack` does: everything decoded when it was presented.
    acked: AtomicU64,
}

impl SyntheticScreen {
    pub fn new(size: ScreenSize, control: bool) -> agenthub_core::Result<Self> {
        Ok(Self {
            size,
            control,
            image: Mutex::new(ScreenImage::new(size.width, size.height)?),
            changed: Mutex::new(Vec::new()),
            decoded: AtomicU64::new(0),
            acked: AtomicU64::new(0),
        })
    }

    /// Decodes a picture as a viewer does and remembers what it changed.
    pub fn receive(&self, rects: &[EncodedRect]) -> agenthub_core::Result<()> {
        let drawn = self.image.lock().unwrap_or_else(std::sync::PoisonError::into_inner).apply(rects)?;
        self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(drawn);
        self.decoded.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Pictures decoded and not yet acknowledged, which a device counts against its limit.
    pub fn in_flight(&self) -> u64 {
        let acked = self.acked.load(Ordering::SeqCst);
        self.decoded.load(Ordering::SeqCst) - acked
    }
}

impl ScreenSource for SyntheticScreen {
    fn size(&self) -> ScreenSize {
        self.size
    }

    fn control(&self) -> bool {
        self.control
    }

    fn take_changes(&self) -> Vec<ScreenPatch> {
        let changed = std::mem::take(&mut *self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let image = self.image.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        changed.into_iter().map(|rect| image.patch(rect)).collect()
    }

    fn presented(&self) {
        self.acked.fetch_max(self.decoded.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    fn input(&self, _: &[InputEvent]) -> agenthub_core::Result<()> {
        Ok(())
    }

    fn close(&self) {}
}

/// Draws made-up desktops: a background, a few windows, and one window that moves a little with each frame.
pub struct DesktopPainter {
    size: ScreenSize,
    pixels: Vec<u8>,
    encoder: ScreenEncoder,
}

/// A window on the made-up desktop: where it is and its colour (BGRA).
const WINDOWS: [(u32, u32, u32, u32, [u8; 4]); 3] =
    [(120, 90, 760, 520, [245, 245, 245, 255]), (980, 160, 640, 420, [52, 44, 40, 255]), (300, 700, 900, 260, [230, 214, 196, 255])];
const TITLE_BAR: u32 = 28;

impl DesktopPainter {
    pub fn new(size: ScreenSize) -> Self {
        Self { size, pixels: vec![0; size.width as usize * size.height as usize * 4], encoder: ScreenEncoder::new(DEFAULT_QUALITY) }
    }

    /// Frame `n` as changed JPEG rectangles; `None` when nothing changed.
    pub fn frame(&mut self, n: u64) -> agenthub_core::Result<Option<Vec<EncodedRect>>> {
        let dirty = self.paint(n);
        let frame = Frame {
            width: self.size.width,
            height: self.size.height,
            stride: self.size.width as usize * 4,
            bgra: &self.pixels,
            dirty: dirty.as_deref(),
        };
        self.encoder.encode(&frame)
    }

    /// Paints frame `n`; returns the rectangles that changed (`None`: all of it).
    fn paint(&mut self, n: u64) -> Option<Vec<Rect>> {
        if n == 0 {
            self.background();
            for (x, y, w, h, color) in WINDOWS {
                self.window(x, y, w, h, color);
            }
            return None;
        }
        // A cursor-sized box sweeping across the first window, and every 30th frame the dark window "scrolls".
        let (x0, y0, w0, _, color) = WINDOWS[0];
        let lane = Rect::new(x0 + 20, y0 + TITLE_BAR + 40, w0 - 40, 40);
        self.fill(lane, color);
        let at = lane.x + ((n * 12) % u64::from(lane.w - 40)) as u32;
        self.fill(Rect::new(at, lane.y + 5, 40, 30), [200, 120, 40, 255]);
        let mut dirty = vec![lane];
        if n.is_multiple_of(30) {
            let (x, y, w, h, _) = WINDOWS[1];
            let content = Rect::new(x + 10, y + TITLE_BAR + 10, w - 20, h - TITLE_BAR - 20);
            let shade = (n / 30 % 5) as u8 * 30 + 40;
            self.fill(content, [shade, shade + 10, shade + 20, 255]);
            dirty.push(content);
        }
        Some(dirty)
    }

    fn background(&mut self) {
        let (w, h) = (self.size.width, self.size.height);
        for y in 0..h {
            for x in 0..w {
                let i = (y as usize * w as usize + x as usize) * 4;
                self.pixels[i..i + 4].copy_from_slice(&[(160 + y * 60 / h) as u8, (90 + x * 50 / w) as u8, 70, 255]);
            }
        }
    }

    fn window(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        self.fill(Rect::new(x, y, w, h), color);
        self.fill(Rect::new(x, y, w, TITLE_BAR), [210, 210, 210, 255]);
        for (k, dot) in [[90, 95, 255, 255], [60, 190, 255, 255], [80, 200, 90, 255]].into_iter().enumerate() {
            self.fill(Rect::new(x + 10 + k as u32 * 18, y + 9, 10, 10), dot);
        }
        for line in 0..(h.saturating_sub(TITLE_BAR + 30) / 22) {
            let width = (w - 60) * (3 + (line * 7 + x) % 5) / 8;
            self.fill(Rect::new(x + 30, y + TITLE_BAR + 20 + line * 22, width, 8), [150, 150, 150, 255]);
        }
    }

    fn fill(&mut self, rect: Rect, color: [u8; 4]) {
        let rect = rect.clamp_to(self.size.width, self.size.height);
        for y in rect.y..rect.bottom() {
            let start = (y as usize * self.size.width as usize + rect.x as usize) * 4;
            for pixel in self.pixels[start..start + rect.w as usize * 4].as_chunks_mut::<4>().0 {
                *pixel = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_after_the_first_change_only_a_small_part() {
        let size = ScreenSize { width: 1920, height: 1080 };
        let mut painter = DesktopPainter::new(size);
        let screen = SyntheticScreen::new(size, false).unwrap();
        screen.receive(&painter.frame(0).unwrap().unwrap()).unwrap();
        let whole: u64 = screen.take_changes().iter().map(|p| u64::from(p.rect.w * p.rect.h)).sum();
        assert_eq!(whole, 1920 * 1080);
        screen.receive(&painter.frame(1).unwrap().unwrap()).unwrap();
        let small: u64 = screen.take_changes().iter().map(|p| u64::from(p.rect.w * p.rect.h)).sum();
        assert!(small < whole / 10, "{small}");
    }

    #[test]
    fn one_presentation_of_two_merged_pictures_acknowledges_both() {
        let size = ScreenSize { width: 640, height: 480 };
        let mut painter = DesktopPainter::new(size);
        let screen = SyntheticScreen::new(size, false).unwrap();
        screen.receive(&painter.frame(0).unwrap().unwrap()).unwrap();
        screen.receive(&painter.frame(1).unwrap().unwrap()).unwrap();
        assert_eq!(screen.in_flight(), 2);
        screen.take_changes();
        screen.presented();
        assert_eq!(screen.in_flight(), 0, "the device may send two more, as core's ack of the newest seq allows");
        screen.presented();
        assert_eq!(screen.in_flight(), 0);
    }
}
