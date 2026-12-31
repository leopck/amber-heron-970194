//! Files from the server (project files, generated files, attachments) saved through the signed-in client, so no
//! browser or `file:` address ever sees them. Nothing is overwritten, and the app marks every file as coming from
//! the internet before it gets its final name.
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use reqwest::Method;
use reqwest::header::CONTENT_DISPOSITION;
use tokio::io::AsyncWriteExt;

use url::Url;

use crate::api::Download;
use crate::error::{Error, Result};
use crate::net::http::Http;

/// Marks a downloaded file as coming from the internet (`com.apple.quarantine` on the Mac, `Zone.Identifier` on
/// Windows), given the file and where it came from. Called on the finished temporary file, before its final name.
pub type MarkFromInternet = dyn Fn(&Path, &Url) -> Result<()> + Send + Sync;

/// Temporary names tried beside the destination before giving up.
const TEMPORARY_NAMES: u32 = 100;

/// Saves the server path `path` to `dest`, which must not exist yet: written beside it under a new temporary name,
/// marked by `mark`, then renamed. Nothing existing is ever overwritten.
pub(crate) async fn download(
    http: &Http,
    path: &str,
    dest: &Path,
    progress: &(dyn Fn(u64) + Send + Sync),
    mark: &MarkFromInternet,
) -> Result<Download> {
    let url = http.url(path)?;
    if url.origin() != http.server().origin() {
        return Err(Error::Refused(format!("{url} is not on the server")));
    }
    let response = http.send(http.request(Method::GET, &url)).await?;
    let filename = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(disposition_filename);
    // Taking the final name first: a file that appears there meanwhile is never replaced.
    create_new(dest).await?;
    let saved = save(response, dest, &url, progress, mark).await;
    if saved.is_err() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    Ok(Download {
        bytes: saved?,
        filename,
    })
}

async fn save(
    response: reqwest::Response,
    dest: &Path,
    url: &Url,
    progress: &(dyn Fn(u64) + Send + Sync),
    mark: &MarkFromInternet,
) -> Result<u64> {
    let (temp, file) = new_temporary(dest).await?;
    let written = write_body(response, file, progress)
        .await
        .and_then(|bytes| mark(&temp, url).map(|()| bytes));
    match written {
        Ok(bytes) => {
            tokio::fs::rename(&temp, dest).await?;
            Ok(bytes)
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp).await;
            Err(e)
        }
    }
}

async fn create_new(path: &Path) -> Result<tokio::fs::File> {
    match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
    {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::Io(format!("{} already exists", path.display())))
        }
        other => Ok(other?),
    }
}

/// `<dest>.part`, or `<dest>.1.part`, … when that is taken (an earlier download that did not finish).
async fn new_temporary(dest: &Path) -> Result<(PathBuf, tokio::fs::File)> {
    let base = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 0..TEMPORARY_NAMES {
        let name = if n == 0 {
            format!("{base}.part")
        } else {
            format!("{base}.{n}.part")
        };
        let temp = dest.with_file_name(name);
        match create_new(&temp).await {
            Ok(file) => return Ok((temp, file)),
            Err(Error::Io(_)) if temp.exists() => continue,
            Err(e) => return Err(e),
        }
    }
    Err(Error::Io(format!(
        "no free temporary name beside {}",
        dest.display()
    )))
}

async fn write_body(
    response: reqwest::Response,
    mut file: tokio::fs::File,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<u64> {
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
    let parameters: Vec<(&str, &str)> = header
        .split(';')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    let encoded = parameters
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("filename*"))
        .and_then(|(_, v)| {
            let (_, value) = v.split_once("''")?;
            percent_decode(value)
        });
    let plain = || {
        parameters
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("filename"))
            .map(|(_, v)| v.trim_matches('"').to_string())
    };
    let name = encoded.or_else(plain)?;
    let last = name.rsplit(['/', '\\']).next()?;
    let safe = safe_file_name(last);
    (!safe.is_empty()).then_some(safe)
}

/// Characters that change the direction text is shown in: they can make `exe.txt` look like `txt.exe`.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Names Windows keeps for devices, with any extension.
const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// A file name safe on every desktop: no path separators, `:` (also an alternate data stream on Windows), other
/// characters Windows refuses, control or direction characters, no trailing dots or spaces, and no device name.
/// Empty when nothing usable is left.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !is_direction_mark(*c))
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.');
    let stem = trimmed.split('.').next().unwrap_or_default().trim();
    if RESERVED_WINDOWS_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem))
    {
        return format!("_{trimmed}");
    }
    trimmed.to_string()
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
        assert_eq!(
            disposition_filename("attachment; filename=\"report.pdf\"").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            disposition_filename(
                "attachment; filename=\"a.txt\"; filename*=UTF-8''r%C3%A9sum%C3%A9.txt"
            )
            .as_deref(),
            Some("résumé.txt")
        );
        assert_eq!(
            disposition_filename("attachment; filename=\"../../etc/passwd\"").as_deref(),
            Some("passwd")
        );
        assert_eq!(
            disposition_filename("attachment; filename=\"..\"").as_deref(),
            None
        );
        assert_eq!(disposition_filename("inline").as_deref(), None);
    }

    #[test]
    fn makes_names_safe_on_every_desktop() {
        assert_eq!(safe_file_name("report:v2.pdf"), "report_v2.pdf");
        assert_eq!(
            safe_file_name("notes.txt:Zone.Identifier"),
            "notes.txt_Zone.Identifier"
        );
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("lpt9"), "_lpt9");
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("a<b>|c?.txt. . "), "a_b__c_.txt");
        assert_eq!(safe_file_name(".hidden"), "hidden");
        assert_eq!(safe_file_name(" ..\u{0007} "), "");
        assert_eq!(safe_file_name("résumé 2026.pdf"), "résumé 2026.pdf");
    }
}
