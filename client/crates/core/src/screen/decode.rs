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

/// Larger screens are refused before anything is allocated: a hostile peer could announce any size.
pub const MAX_SCREEN_SIDE: u32 = 8192;

/// Checks a screen size someone announced.
pub fn check_screen_size(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_SCREEN_SIDE || height > MAX_SCREEN_SIDE {
        return Err(Error::Image(format!(
            "a {width}x{height} screen is not accepted (at most {MAX_SCREEN_SIDE} per side)"
        )));
    }
    Ok(())
}

impl ScreenImage {
    /// A black screen.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        check_screen_size(width, height)?;
        let mut bgra = vec![0; width as usize * height as usize * 4];
        bgra.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|pixel| pixel[3] = 255);
        Ok(Self {
            width,
            height,
            bgra,
        })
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
        let decoded = decode_all(rects, self.width, self.height)?;
        self.draw_all(&decoded)
    }

    /// Draws rectangles decoded by [`decode_all`] (which can run without holding the image).
    pub(crate) fn draw_all(&mut self, decoded: &[(Rect, Vec<u8>)]) -> Result<Vec<Rect>> {
        if let Some((rect, _)) = decoded
            .iter()
            .find(|(rect, _)| rect.right() > self.width || rect.bottom() > self.height)
        {
            return Err(Error::Image(format!(
                "{rect:?} lies outside the {}x{} screen",
                self.width, self.height
            )));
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

/// Decodes rectangles for a `width` x `height` screen. Every rectangle must lie inside it and its JPEG must say
/// exactly its size: both are checked before any pixel is decoded.
pub(crate) fn decode_all(
    rects: &[EncodedRect],
    width: u32,
    height: u32,
) -> Result<Vec<(Rect, Vec<u8>)>> {
    if let Some(outside) = rects
        .iter()
        .find(|r| r.rect.is_empty() || r.rect.right() > width || r.rect.bottom() > height)
    {
        return Err(Error::Image(format!(
            "{:?} lies outside the {width}x{height} screen",
            outside.rect
        )));
    }
    rects
        .par_iter()
        .map(|encoded| Ok((encoded.rect, decode_jpeg_bgra(&encoded.jpeg, encoded.rect)?)))
        .collect()
}

fn decode_jpeg_bgra(jpeg: &[u8], rect: Rect) -> Result<Vec<u8>> {
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::BGRA)
        .set_max_width(rect.w as usize)
        .set_max_height(rect.h as usize);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder
        .decode_headers()
        .map_err(|e| Error::Image(format!("broken JPEG: {e:?}")))?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| Error::Image("JPEG without a size".into()))?;
    if (width as u32, height as u32) != (rect.w, rect.h) {
        return Err(Error::Image(format!(
            "a {width}x{height} JPEG was sent for {rect:?}"
        )));
    }
    let pixels = decoder
        .decode()
        .map_err(|e| Error::Image(format!("broken JPEG: {e:?}")))?;
    if pixels.len() != rect.w as usize * rect.h as usize * 4 {
        return Err(Error::Image(format!(
            "the JPEG for {rect:?} decoded to {} bytes",
            pixels.len()
        )));
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Frame, ScreenEncoder, read_picture_frame, write_picture_frame};

    /// A small deterministic generator, so a failure can be replayed.
    struct Noise(u64);

    impl Noise {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn valid_frame() -> Vec<u8> {
        let pixels: Vec<u8> = (0..200 * 130 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let frame = Frame {
            width: 200,
            height: 130,
            stride: 800,
            bgra: &pixels,
            dirty: None,
        };
        let rects = ScreenEncoder::new(70).encode(&frame).unwrap().unwrap();
        write_picture_frame(1, 1, &rects)
    }

    /// What a viewer does with a picture frame from the network; it must fail cleanly, never panic or blow up.
    fn take(image: &mut ScreenImage, data: &[u8]) -> Result<Vec<Rect>> {
        let frame = read_picture_frame(data)?;
        let decoded = decode_all(&frame.rects, image.width(), image.height())?;
        image.draw_all(&decoded)
    }

    #[test]
    fn survives_broken_and_hostile_frames() {
        let valid = valid_frame();
        let mut image = ScreenImage::new(200, 130).unwrap();
        assert!(take(&mut image, &valid).is_ok());
        let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
        for round in 0..3000 {
            let mut data = valid.clone();
            match round % 4 {
                // Flip bytes anywhere, headers included.
                0 => (0..1 + noise.below(8)).for_each(|_| {
                    let at = noise.below(data.len());
                    data[at] = noise.next() as u8;
                }),
                // Cut it short.
                1 => data.truncate(noise.below(data.len())),
                // Rewrite a rectangle header with arbitrary sides and lengths.
                2 => {
                    let at = 12 + noise.below(11);
                    data[at] = noise.next() as u8;
                    data[at + 1] = noise.next() as u8;
                }
                // Pure garbage after a valid picture header.
                _ => {
                    data.truncate(12);
                    data.extend((0..noise.below(4096)).map(|_| noise.next() as u8));
                }
            }
            let _ = take(&mut image, &data);
        }
    }

    #[test]
    fn refuses_a_jpeg_larger_than_its_rectangle_before_decoding_it() {
        let pixels = vec![200u8; 640 * 480 * 4];
        let big = Frame {
            width: 640,
            height: 480,
            stride: 640 * 4,
            bgra: &pixels,
            dirty: None,
        };
        let jpeg = crate::screen::encode_picture(&big, 640, 50).unwrap().jpeg;
        let lie = [EncodedRect {
            rect: Rect::new(0, 0, 8, 8),
            jpeg,
        }];
        assert!(matches!(decode_all(&lie, 64, 64), Err(Error::Image(_))));
    }

    #[test]
    fn refuses_announced_screens_too_large_to_hold() {
        assert!(matches!(
            ScreenImage::new(60_000, 60_000),
            Err(Error::Image(_))
        ));
        assert!(matches!(ScreenImage::new(0, 10), Err(Error::Image(_))));
        assert!(ScreenImage::new(MAX_SCREEN_SIDE, 16).is_ok());
    }

    #[test]
    fn a_viewer_ends_with_the_senders_screen() {
        let (width, height) = (300u32, 140u32);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let shade = if (index as u32 % width) < 150 {
                40
            } else {
                200
            };
            pixel.copy_from_slice(&[shade, shade, shade, 255]);
        }
        let frame = Frame {
            width,
            height,
            stride: width as usize * 4,
            bgra: &pixels,
            dirty: None,
        };
        let rects = ScreenEncoder::new(95).encode(&frame).unwrap().unwrap();
        let mut image = ScreenImage::new(width, height).unwrap();
        let changed = image.apply(&rects).unwrap();
        assert_eq!(changed.len(), rects.len());
        let worst = image
            .bgra()
            .iter()
            .zip(&pixels)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 12, "JPEG error too large: {worst}");
    }

    #[test]
    fn refuses_a_rectangle_outside_the_screen_without_drawing_anything() {
        let pixels = vec![255u8; 64 * 64 * 4];
        let frame = Frame {
            width: 64,
            height: 64,
            stride: 256,
            bgra: &pixels,
            dirty: None,
        };
        let mut rects = ScreenEncoder::new(80).encode(&frame).unwrap().unwrap();
        let mut image = ScreenImage::new(32, 32).unwrap();
        assert!(matches!(image.apply(&rects), Err(Error::Image(_))));
        rects[0].jpeg.truncate(20);
        assert!(matches!(
            ScreenImage::new(64, 64).unwrap().apply(&rects),
            Err(Error::Image(_))
        ));
        assert!(
            image
                .bgra()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 255])
        );
    }
}
