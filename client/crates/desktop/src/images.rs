//! Pictures in conversations: decoded off the drawing thread at the size they are shown, kept up to a fixed number of
//! bytes, least recently drawn first out. Evicted pictures are also removed from the GPU atlas.

use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};

use gpui::{App, AppContext, Context, RenderImage, SharedString, Task};
use image::{Frame, RgbaImage};

/// Pixels of one picture, BGRA as gpui draws them, row by row without padding.
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct LoadError(pub String);

/// Decoded pictures kept in memory at most; beyond it the least recently drawn are dropped.
pub const PICTURE_BUDGET_BYTES: usize = 24 << 20;

pub type LoadFuture = Pin<Box<dyn Future<Output = Result<Decoded, LoadError>> + Send>>;

/// Fetches and decodes a picture to fit in `max_px` × `max_px`. Runs on a background thread.
pub trait ImageLoader: Send + Sync + 'static {
    fn load(&self, url: SharedString, max_px: u32) -> LoadFuture;
}

/// Pictures fetched and decoded by the signed-in client (addresses on the server or on the web).
pub struct ClientImages(pub agenthub_core::Client);

impl ImageLoader for ClientImages {
    fn load(&self, url: SharedString, max_px: u32) -> LoadFuture {
        let client = self.0.clone();
        Box::pin(async move {
            let image = client
                .image(&url, max_px, agenthub_core::api::PixelFormat::Bgra)
                .await
                .map_err(|e| LoadError(e.to_string()))?;
            let image = Arc::unwrap_or_clone(image);
            Ok(Decoded { width: image.width, height: image.height, bgra: image.pixels })
        })
    }
}

/// What a row shows for a picture.
#[derive(Clone)]
pub enum ImageState {
    Loading,
    Ready(Arc<RenderImage>),
    Failed(SharedString),
}

enum Slot {
    Loading(#[allow(dead_code)] Task<()>),
    Ready { image: Arc<RenderImage>, bytes: usize, last_used: u64 },
    Failed(SharedString),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    url: SharedString,
    max_px: u32,
}

pub struct ImageStore {
    loader: Arc<dyn ImageLoader>,
    slots: HashMap<Key, Slot>,
    budget_bytes: usize,
    used_bytes: usize,
    clock: u64,
}

impl ImageStore {
    pub fn new(loader: Arc<dyn ImageLoader>, budget_bytes: usize) -> Self {
        Self { loader, slots: HashMap::new(), budget_bytes, used_bytes: 0, clock: 0 }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn ready_count(&self) -> usize {
        self.slots.values().filter(|s| matches!(s, Slot::Ready { .. })).count()
    }

    /// The picture for a row being drawn. Starts loading it the first time it is asked for.
    pub fn fetch(&mut self, url: &SharedString, max_px: u32, cx: &mut Context<Self>) -> ImageState {
        self.clock += 1;
        let key = Key { url: url.clone(), max_px };
        match self.slots.get_mut(&key) {
            Some(Slot::Ready { image, last_used, .. }) => {
                *last_used = self.clock;
                ImageState::Ready(image.clone())
            }
            Some(Slot::Failed(reason)) => ImageState::Failed(reason.clone()),
            Some(Slot::Loading(_)) => ImageState::Loading,
            None => {
                let task = self.start_load(key.clone(), cx);
                self.slots.insert(key, Slot::Loading(task));
                ImageState::Loading
            }
        }
    }

    fn start_load(&self, key: Key, cx: &mut Context<Self>) -> Task<()> {
        let load = self.loader.load(key.url.clone(), key.max_px);
        let prepared = cx.background_spawn(async move { load.await.and_then(to_render_image) });
        cx.spawn(async move |this, cx| {
            let result = prepared.await;
            this.update(cx, |this, cx| this.finish_load(key, result, cx)).ok();
        })
    }

    fn finish_load(&mut self, key: Key, result: Result<(Arc<RenderImage>, usize), LoadError>, cx: &mut Context<Self>) {
        let slot = match result {
            Ok((image, bytes)) => {
                self.used_bytes += bytes;
                Slot::Ready { image, bytes, last_used: self.clock }
            }
            Err(e) => Slot::Failed(e.0.into()),
        };
        self.slots.insert(key, slot);
        self.evict_over_budget(cx);
        cx.notify();
    }

    fn evict_over_budget(&mut self, cx: &mut App) {
        while self.used_bytes > self.budget_bytes {
            let Some(oldest) = self.least_recently_used() else { return };
            if let Some(Slot::Ready { image, bytes, .. }) = self.slots.remove(&oldest) {
                self.used_bytes -= bytes;
                cx.drop_image(image, None);
            }
        }
    }

    fn least_recently_used(&self) -> Option<Key> {
        self.slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { last_used, .. } => Some((k, *last_used)),
                _ => None,
            })
            .min_by_key(|(_, t)| *t)
            .map(|(k, _)| k.clone())
    }
}

/// Wraps decoded pixels for gpui, on the background thread. gpui keeps BGRA in an `RgbaImage` buffer.
fn to_render_image(decoded: Decoded) -> Result<(Arc<RenderImage>, usize), LoadError> {
    let bytes = decoded.bgra.len();
    let buffer = RgbaImage::from_raw(decoded.width, decoded.height, decoded.bgra)
        .ok_or_else(|| LoadError(format!("picture data does not match {}×{}", decoded.width, decoded.height)))?;
    Ok((Arc::new(RenderImage::new([Frame::new(buffer)])), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_reach_gpui_unchanged() {
        let decoded = Decoded { width: 1, height: 1, bgra: vec![30, 20, 10, 255] };
        let (image, bytes) = to_render_image(decoded).expect("valid picture");
        assert_eq!(bytes, 4);
        assert_eq!(image.as_bytes(0), Some(&[30u8, 20, 10, 255][..]));
    }

    #[test]
    fn conversion_rejects_short_data() {
        let decoded = Decoded { width: 2, height: 2, bgra: vec![0; 4] };
        assert!(to_render_image(decoded).is_err());
    }
}
