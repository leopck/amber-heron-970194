//! Files from the server (project files, generated files, attachments) saved through the signed-in client, so no
//! browser or `file:` address ever sees them.
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use reqwest::Method;
use reqwest::header::CONTENT_DISPOSITION;
use tokio::io::AsyncWriteExt;

use crate::api::Download;
use crate::error::{Error, Result};
use crate::net::http::Http;

/// Saves the server path `path` to `dest`: written beside it under a temporary name, renamed when complete.
pub(crate) async fn download(http: &Http, path: &str, dest: &Path, progress: &(dyn Fn(u64) + Send + Sync)) -> Result<Download> {
    let url = http.url(path)?;
    if url.origin() != http.server().origin() {
        return Err(Error::Refused(format!("{url} is not on the server")));
    }
    let response = http.send(http.request(Method::GET, &url)).await?;
    let filename = response.headers().get(CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).and_then(disposition_filename);
    let temp = temporary_path(dest);
    let written = write_body(response, &temp, progress).await;
    match written {
        Ok(bytes) => {
            tokio::fs::rename(&temp, dest).await?;
            Ok(Download { bytes, filename })
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp).await;
            Err(e)
        }
    }
}

fn temporary_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".part");
    dest.with_file_name(name)
}

async fn write_body(response: reqwest::Response, temp: &Path, progress: &(dyn Fn(u64) + Send + Sync)) -> Result<u64> {
    let mut file = tokio::fs::File::create(temp).await?;
    let mut body = response.bytes_stream();
    let mut bytes = 0u64;
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        file.write_all(&chunk).await?;
        bytes += chunk.len() as u64;
        progress(bytes);
    }
    file.flush().await?;
    file.sync_all().await?;
    Ok(bytes)
}

/// The file name of a `Content-Disposition` header: `filename*=UTF-8''…` first, then `filename="…"`. Only the last
/// path component is kept, so a hostile name cannot point elsewhere.
fn disposition_filename(header: &str) -> Option<String> {
    let parameters: Vec<(&str, &str)> =
        header.split(';').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
    let encoded = parameters.iter().find(|(k, _)| k.eq_ignore_ascii_case("filename*")).and_then(|(_, v)| {
        let (_, value) = v.split_once("''")?;
        percent_decode(value)
    });
    let plain = || parameters.iter().find(|(k, _)| k.eq_ignore_ascii_case("filename")).map(|(_, v)| v.trim_matches('"').to_string());
    let name = encoded.or_else(plain)?;
    let last = name.rsplit(['/', '\\']).next()?.trim().to_string();
    (!last.is_empty() && last != "." && last != "..").then_some(last)
}

fn percent_decode(value: &str) -> Option<String> {
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            out.push((high * 16 + low) as u8);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_suggested_name_and_keeps_only_its_last_part() {
        assert_eq!(disposition_filename("attachment; filename=\"report.pdf\"").as_deref(), Some("report.pdf"));
        assert_eq!(disposition_filename("attachment; filename=\"a.txt\"; filename*=UTF-8''r%C3%A9sum%C3%A9.txt").as_deref(), Some("résumé.txt"));
        assert_eq!(disposition_filename("attachment; filename=\"../../etc/passwd\"").as_deref(), Some("passwd"));
        assert_eq!(disposition_filename("attachment; filename=\"..\"").as_deref(), None);
        assert_eq!(disposition_filename("inline").as_deref(), None);
    }
}
