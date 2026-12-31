//! Pictures for the conversation: fetched once (kept on disk), decoded and scaled to the size they are shown at,
//! with premultiplied alpha, off the drawing thread. Recently used ones stay in memory.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use reqwest::Method;
use sha2::{Digest, Sha256};

use crate::api::{Image, PixelFormat};
use crate::error::{Error, Result};
use crate::net::http::{Http, TRANSFER_STALL, next_chunk};
use crate::screen::{fit_within, resize_bgra};
use crate::sync::lock;

/// Decoded pictures kept in memory, in bytes.
const MEMORY_BUDGET: usize = 48 << 20;
/// Larger files are not decoded (a decompression bomb would take all memory).
const MAX_FILE_BYTES: usize = 40 << 20;
const MAX_PIXELS: u64 = 64_000_000;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    url: String,
    max_px: u32,
    format: PixelFormat,
}

#[derive(Default)]
struct Memory {
    images: HashMap<Key, (Arc<Image>, u64)>,
    bytes: usize,
    tick: u64,
}

impl Memory {
    fn get(&mut self, key: &Key) -> Option<Arc<Image>> {
        self.tick += 1;
        let tick = self.tick;
        self.images.get_mut(key).map(|(image, used)| {
            *used = tick;
            image.clone()
        })
    }

    fn insert(&mut self, key: Key, image: Arc<Image>) {
        self.tick += 1;
        self.bytes += image.pixels.len();
        if let Some((old, _)) = self.images.insert(key, (image, self.tick)) {
            self.bytes -= old.pixels.len();
        }
        while self.bytes > MEMORY_BUDGET && self.images.len() > 1 {
            let oldest = self
                .images
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone());
            let Some((image, _)) = oldest.and_then(|k| self.images.remove(&k)) else {
                break;
            };
            self.bytes -= image.pixels.len();
        }
    }
}

pub(crate) struct Images {
    http: Http,
    dir: PathBuf,
    memory: Mutex<Memory>,
}

impl Images {
    pub(crate) fn new(http: Http, dir: PathBuf) -> Self {
        Self {
            http,
            dir,
            memory: Mutex::default(),
        }
    }

    /// Forgets every picture, in memory and on disk (signing out, or another person signing in).
    pub(crate) async fn clear(&self) -> Result<()> {
        *lock(&self.memory) = Memory::default();
        match tokio::fs::remove_dir_all(&self.dir).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub(crate) async fn image(
        &self,
        url: &str,
        max_px: u32,
        format: PixelFormat,
    ) -> Result<Arc<Image>> {
        let key = Key {
            url: url.to_string(),
            max_px,
            format,
        };
        if let Some(image) = lock(&self.memory).get(&key) {
            return Ok(image);
        }
        let bytes = self.fetch(url).await?;
        let image = Arc::new(
            tokio::task::spawn_blocking(move || decode(&bytes, max_px, format))
                .await
                .map_err(|e| Error::Image(e.to_string()))??,
        );
        lock(&self.memory).insert(key, image.clone());
        Ok(image)
    }

    /// The file's bytes from the disk cache, or from the network (then kept).
    async fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let address = self.http.url(url)?;
        let path = self
            .dir
            .join(hex(&Sha256::digest(address.as_str().as_bytes())));
        if let Ok(bytes) = tokio::fs::read(&path).await {
            return Ok(bytes);
        }
        let response = self
            .http
            .open(self.http.request(Method::GET, &address))
            .await?;
        if response
            .content_length()
            .is_some_and(|n| n as usize > MAX_FILE_BYTES)
        {
            return Err(Error::Image("the picture is too large".into()));
        }
        let bytes = read_picture(response).await?;
        tokio::fs::create_dir_all(&self.dir).await?;
        let temp = path.with_extension("part");
        tokio::fs::write(&temp, &bytes).await?;
        tokio::fs::rename(&temp, &path).await?;
        Ok(bytes)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Decodes a PNG, JPEG, GIF (first frame) or WebP and scales it so its longest side is at most `max_px`.
pub(crate) fn decode(bytes: &[u8], max_px: u32, format: PixelFormat) -> Result<Image> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Image(e.to_string()))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| Error::Image(e.to_string()))?;
    if width as u64 * height as u64 > MAX_PIXELS {
        return Err(Error::Image(format!(
            "a {width}x{height} picture is too large"
        )));
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|e| Error::Image(e.to_string()))?
        .into_rgba8();
    let (width, height) = decoded.dimensions();
    let mut pixels = decoded.into_raw();
    premultiply(&mut pixels);
    let (to_width, to_height) = fit_within(width, height, max_px.max(1));
    if (to_width, to_height) != (width, height) {
        pixels = resize_bgra(pixels, width, height, to_width, to_height)?;
    }
    if format == PixelFormat::Bgra {
        pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2));
    }
    Ok(Image {
        width: to_width,
        height: to_height,
        format,
        pixels,
    })
}

/// Before scaling, so transparent pixels do not bleed their colour into their neighbours.
fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u16;
        if alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u16 * alpha + 127) / 255) as u8;
            }
        }
    }
}

/// The picture's bytes, refused past [`MAX_FILE_BYTES`]; gives up when the transfer stalls.
async fn read_picture(response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = next_chunk(&mut body, TRANSFER_STALL).await? {
        if bytes.len() + chunk.len() > MAX_FILE_BYTES {
            return Err(Error::Image("the picture is too large".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(pixel));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn scales_down_to_the_display_size_with_premultiplied_alpha() {
        let image = decode(&png(400, 200, [200, 100, 50, 128]), 100, PixelFormat::Rgba).unwrap();
        assert_eq!(
            (image.width, image.height, image.pixels.len()),
            (100, 50, 100 * 50 * 4)
        );
        let pixel = &image.pixels[..4];
        assert!(
            pixel[0].abs_diff(100) <= 1 && pixel[3].abs_diff(128) <= 1,
            "{pixel:?}"
        );
    }

    #[test]
    fn never_scales_up_and_can_give_bgra() {
        let image = decode(&png(10, 20, [255, 0, 0, 255]), 1000, PixelFormat::Bgra).unwrap();
        assert_eq!((image.width, image.height), (10, 20));
        assert_eq!(&image.pixels[..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn refuses_what_is_not_a_picture() {
        assert!(matches!(
            decode(b"not an image", 100, PixelFormat::Rgba),
            Err(Error::Image(_))
        ));
    }
}
