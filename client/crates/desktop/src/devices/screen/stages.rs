//! When a picture passed each stage on its way through the remote screen view, for `--bench-remote-screen`.
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// The view heard of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    /// It arrived from the device, before decoding.
    pub arrived: Instant,
    /// The drawing thread heard that it was decoded.
    pub delivered: Instant,
}

/// A background thread cut the changed tiles of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TilesMade {
    pub received: Received,
    pub started: Instant,
    pub made: Instant,
}

/// The way of the oldest picture a drawing showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureStages {
    pub tiles: TilesMade,
    /// The drawing thread put the tiles in place.
    pub applied: Instant,
    /// The drawing that shows them started painting the tiles, which uploads the new ones to the GPU's atlas...
    pub painting: Instant,
    /// ... and finished.
    pub painted: Instant,
}

pub type StageLog = Rc<RefCell<Vec<PictureStages>>>;
