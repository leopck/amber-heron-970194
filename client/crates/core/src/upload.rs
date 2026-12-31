//! Files of any size, sent in pieces (`/api/conversations/:id/attachments/uploads`). A dropped connection
//! continues from the bytes the server already has, as the web does.
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use reqwest::Method;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::api::Attachment;
use crate::error::{Error, Result};
use crate::net::http::Http;
use crate::turns::attachment;

/// Failures in a row before giving up: 1 s doubling to 30 s, about two minutes without progress.
const RETRIES: u32 = 8;
/// Pieces are at most this large, whatever the server allows, to keep memory small on phones.
const MAX_PIECE: u64 = 4 << 20;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    id: String,
    offset: u64,
    chunk_bytes: u64,
}

#[derive(Deserialize)]
struct Offset {
    offset: u64,
}

/// A failure worth another try: no answer, a server error, or "not the current offset".
fn is_temporary(error: &Error) -> bool {
    match error {
        Error::Network(_) => true,
        Error::Server { status, .. } => *status >= 500 || *status == 409,
        _ => false,
    }
}

pub(crate) async fn upload(
    http: &Http,
    conversation: &str,
    path: &Path,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<Attachment> {
    let metadata = tokio::fs::metadata(path).await?;
    let size = metadata.len();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Io("the file has no name".into()))?;
    let started: Started = http
        .post(
            &format!("/api/conversations/{conversation}/attachments/uploads"),
            &json!({"name": name, "size": size, "modified": modified}),
        )
        .await?;
    let piece_size = started.chunk_bytes.clamp(1, MAX_PIECE);
    let upload_path = format!("/api/attachment-uploads/{}", started.id);
    let mut file = tokio::fs::File::open(path).await?;
    let mut offset = started.offset;
    let mut failures = 0;
    loop {
        let step = if offset >= size {
            http.post::<Value>(&format!("{upload_path}/complete"), &json!({}))
                .await
                .map(Some)
        } else {
            send_piece(
                http,
                &upload_path,
                &mut file,
                offset,
                piece_size.min(size - offset),
            )
            .await
            .map(|next| {
                offset = next;
                None
            })
        };
        match step {
            Ok(Some(done)) => return Ok(attachment(&done)),
            Ok(None) => {
                failures = 0;
                progress(offset);
            }
            Err(e) if is_temporary(&e) && failures < RETRIES => {
                failures += 1;
                tokio::time::sleep(
                    Duration::from_secs(1 << (failures - 1)).min(Duration::from_secs(30)),
                )
                .await;
                if let Ok(known) = http.get::<Offset>(&upload_path).await {
                    offset = known.offset;
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Sends `length` bytes from `offset`; returns the server's new offset.
async fn send_piece(
    http: &Http,
    upload_path: &str,
    file: &mut tokio::fs::File,
    offset: u64,
    length: u64,
) -> Result<u64> {
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut piece = vec![0; length as usize];
    file.read_exact(&mut piece).await?;
    let url = http.url(&format!("{upload_path}?offset={offset}"))?;
    let request = http
        .request(Method::PUT, &url)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(piece);
    let answer: Offset = serde_json::from_slice(&http.send(request).await?.bytes().await?)?;
    Ok(answer.offset)
}
