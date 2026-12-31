use rayon::prelude::*;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{EncodedRect, Rect};
use crate::error::{Error, Result};

/// A viewer's copy of a remote screen, BGRA with rows packed.
pub struct ScreenImage {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// A changed piece of the screen, rows packed (`bgra.len() == rect.w * rect.h * 4`).
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenPatch {
    pub rect: Rect,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for ScreenPatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ScreenPatch({:?})", self.rect)
    }
}

impl ScreenImage {
    /// A black screen.
    pub fn new(width: u32, height: u32) -> Self {
        let mut bgra = vec![0; width as usize * height as usize * 4];
        bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel[3] = 255);
        Self { width, height, bgra }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn bgra(&self) -> &[u8] {
        &self.bgra
    }

    /// Decodes the rectangles (in parallel) and draws them. Returns the rectangles that changed. Nothing is drawn
    /// when one of them is broken or outside the screen.
    pub fn apply(&mut self, rects: &[EncodedRect]) -> Result<Vec<Rect>> {
        let decoded = decode_all(rects)?;
        self.draw_all(&decoded)
    }

    /// Draws rectangles decoded by [`decode_all`] (which can run without holding the image).
    pub(crate) fn draw_all(&mut self, decoded: &[(Rect, Vec<u8>)]) -> Result<Vec<Rect>> {
        if let Some((rect, _)) = decoded.iter().find(|(rect, _)| rect.right() > self.width || rect.bottom() > self.height) {
            return Err(Error::Image(format!("{rect:?} lies outside the {}x{} screen", self.width, self.height)));
        }
        for (rect, pixels) in decoded {
            self.draw(rect, pixels);
        }
        Ok(decoded.iter().map(|(rect, _)| *rect).collect())
    }

    /// A copy of one area of the screen.
    pub fn patch(&self, rect: Rect) -> ScreenPatch {
        let rect = rect.clamp_to(self.width, self.height);
        let mut bgra = Vec::with_capacity(rect.w as usize * rect.h as usize * 4);
        for y in rect.y..rect.bottom() {
            let start = (y as usize * self.width as usize + rect.x as usize) * 4;
            bgra.extend_from_slice(&self.bgra[start..start + rect.w as usize * 4]);
        }
        ScreenPatch { rect, bgra }
    }

    fn draw(&mut self, rect: &Rect, pixels: &[u8]) {
        let row_bytes = rect.w as usize * 4;
        for (row, source) in pixels.chunks_exact(row_bytes).enumerate() {
            let start = ((rect.y as usize + row) * self.width as usize + rect.x as usize) * 4;
            self.bgra[start..start + row_bytes].copy_from_slice(source);
        }
    }
}

pub(crate) fn decode_all(rects: &[EncodedRect]) -> Result<Vec<(Rect, Vec<u8>)>> {
    rects.par_iter().map(|encoded| Ok((encoded.rect, decode_jpeg_bgra(&encoded.jpeg, encoded.rect)?))).collect()
}

fn decode_jpeg_bgra(jpeg: &[u8], rect: Rect) -> Result<Vec<u8>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().map_err(|e| Error::Image(format!("broken JPEG: {e:?}")))?;
    let (width, height) = decoder.dimensions().ok_or_else(|| Error::Image("JPEG without a size".into()))?;
    if (width as u32, height as u32) != (rect.w, rect.h) || pixels.len() != rect.w as usize * rect.h as usize * 4 {
        return Err(Error::Image(format!("a {width}x{height} JPEG was sent for {rect:?}")));
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Frame, ScreenEncoder};

    #[test]
    fn a_viewer_ends_with_the_senders_screen() {
        let (width, height) = (300u32, 140u32);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let shade = if (index as u32 % width) < 150 { 40 } else { 200 };
            pixel.copy_from_slice(&[shade, shade, shade, 255]);
        }
        let frame = Frame { width, height, stride: width as usize * 4, bgra: &pixels, dirty: None };
        let rects = ScreenEncoder::new(95).encode(&frame).unwrap().unwrap();
        let mut image = ScreenImage::new(width, height);
        let changed = image.apply(&rects).unwrap();
        assert_eq!(changed.len(), rects.len());
        let worst = image.bgra().iter().zip(&pixels).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 12, "JPEG error too large: {worst}");
    }

    #[test]
    fn refuses_a_rectangle_outside_the_screen_without_drawing_anything() {
        let pixels = vec![255u8; 64 * 64 * 4];
        let frame = Frame { width: 64, height: 64, stride: 256, bgra: &pixels, dirty: None };
        let mut rects = ScreenEncoder::new(80).encode(&frame).unwrap().unwrap();
        let mut image = ScreenImage::new(32, 32);
        assert!(matches!(image.apply(&rects), Err(Error::Image(_))));
        rects[0].jpeg.truncate(20);
        assert!(matches!(ScreenImage::new(64, 64).apply(&rects), Err(Error::Image(_))));
        assert!(image.bgra().as_chunks::<4>().0.iter().all(|p| *p == [0, 0, 0, 255]));
    }
}
