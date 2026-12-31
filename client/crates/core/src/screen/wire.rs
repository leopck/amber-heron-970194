//! Binary picture frames (kind 1 of docs/DEVICES.md), little endian: kind, 3 zero bytes, session, seq, then per
//! rectangle x, y, w, h (u16 each), the JPEG's length (u32) and the JPEG.
use super::{EncodedRect, Rect};
use crate::error::{Error, Result};

pub(crate) const PICTURE_KIND: u8 = 1;
pub(crate) const HEADER_BYTES: usize = 12;
const RECT_HEADER_BYTES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureFrame {
    pub session: u32,
    pub seq: u32,
    pub rects: Vec<EncodedRect>,
}

pub fn write_picture_frame(session: u32, seq: u32, rects: &[EncodedRect]) -> Vec<u8> {
    let size = HEADER_BYTES
        + rects
            .iter()
            .map(|r| RECT_HEADER_BYTES + r.jpeg.len())
            .sum::<usize>();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&[PICTURE_KIND, 0, 0, 0]);
    out.extend_from_slice(&session.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    for encoded in rects {
        let Rect { x, y, w, h } = encoded.rect;
        for side in [x, y, w, h] {
            out.extend_from_slice(&(side as u16).to_le_bytes());
        }
        out.extend_from_slice(&(encoded.jpeg.len() as u32).to_le_bytes());
        out.extend_from_slice(&encoded.jpeg);
    }
    out
}

pub fn read_picture_frame(data: &[u8]) -> Result<PictureFrame> {
    if data.len() < HEADER_BYTES || data[0] != PICTURE_KIND {
        return Err(Error::Protocol("not a picture frame".into()));
    }
    let mut rects = Vec::new();
    let mut at = HEADER_BYTES;
    while at < data.len() {
        let header = data
            .get(at..at + RECT_HEADER_BYTES)
            .ok_or_else(|| truncated(at))?;
        let side = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]) as u32;
        let length = u32_at(header, 8) as usize;
        let start = at + RECT_HEADER_BYTES;
        let jpeg = data
            .get(start..start + length)
            .ok_or_else(|| truncated(at))?;
        rects.push(EncodedRect {
            rect: Rect::new(side(0), side(2), side(4), side(6)),
            jpeg: jpeg.to_vec(),
        });
        at = start + length;
    }
    Ok(PictureFrame {
        session: u32_at(data, 4),
        seq: u32_at(data, 8),
        rects,
    })
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn truncated(at: usize) -> Error {
    Error::Protocol(format!("picture frame cut off at byte {at}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_wrote() {
        let rects = vec![
            EncodedRect {
                rect: Rect::new(64, 0, 128, 64),
                jpeg: vec![1, 2, 3],
            },
            EncodedRect {
                rect: Rect::new(0, 1000, 1920, 80),
                jpeg: vec![9; 40],
            },
        ];
        let frame = write_picture_frame(7, 42, &rects);
        assert_eq!(&frame[..4], &[1, 0, 0, 0]);
        assert_eq!(
            read_picture_frame(&frame).unwrap(),
            PictureFrame {
                session: 7,
                seq: 42,
                rects
            }
        );
    }

    #[test]
    fn refuses_a_cut_off_frame() {
        let frame = write_picture_frame(
            1,
            1,
            &[EncodedRect {
                rect: Rect::new(0, 0, 1, 1),
                jpeg: vec![0; 10],
            }],
        );
        assert!(matches!(
            read_picture_frame(&frame[..frame.len() - 1]),
            Err(Error::Protocol(_))
        ));
    }
}
