//! Files the app saves from the server carry the system's "downloaded from the internet" mark, so a program an
//! agent wrote and the person downloads is checked like any other download before it runs: Gatekeeper on the Mac
//! (the `com.apple.quarantine` attribute), SmartScreen and Protected View on Windows (the `Zone.Identifier` stream).

use std::path::Path;

/// Who the Mac names as the downloader.
#[cfg(target_os = "macos")]
const AGENT_NAME: &str = "AgentHub";

/// Marks `path`, downloaded from `source` (an http or https address), as coming from the internet. File systems
/// without extended attributes or streams (FAT, some network drives) fail; the file itself is fine then.
pub fn mark_from_internet(path: &Path, source: &str) -> std::io::Result<()> {
    imp::mark(path, source)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};

    const ATTRIBUTE: &str = "com.apple.quarantine";
    /// A download by an application (kLSQuarantineTypeWebDownload with the "downloaded" flag), as browsers write it.
    const FLAGS: &str = "0081";

    /// The attribute's value: flags, seconds since 1970 in hex, the downloading app, and an empty event id.
    pub fn value(now_s: u64) -> String {
        format!("{FLAGS};{now_s:08x};{};", super::AGENT_NAME)
    }

    pub fn mark(path: &Path, _source: &str) -> std::io::Result<()> {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let value = value(now_s);
        let file = CString::new(path.as_os_str().as_bytes())?;
        let name = CString::new(ATTRIBUTE)?;
        // SAFETY: both strings are NUL-terminated and live across the call; the value pointer covers `value.len()` bytes.
        let rc = unsafe { libc::setxattr(file.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
        if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    #[cfg(test)]
    pub fn read(path: &Path) -> std::io::Result<String> {
        let file = CString::new(path.as_os_str().as_bytes())?;
        let name = CString::new(ATTRIBUTE)?;
        let mut buffer = vec![0u8; 256];
        // SAFETY: the buffer is valid for its length; the strings are NUL-terminated.
        let len = unsafe { libc::getxattr(file.as_ptr(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len(), 0, 0) };
        if len < 0 {
            return Err(std::io::Error::last_os_error());
        }
        buffer.truncate(len as usize);
        String::from_utf8(buffer).map_err(std::io::Error::other)
    }
}

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};

    /// Zone 3 is the Internet zone: SmartScreen and Office's Protected View check such files.
    pub fn zone_identifier(source: &str) -> String {
        let host_url: String = source.chars().filter(|c| !c.is_control()).collect();
        format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host_url}\r\n")
    }

    pub fn stream(path: &Path) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        PathBuf::from(name)
    }

    pub fn mark(path: &Path, source: &str) -> std::io::Result<()> {
        std::fs::write(stream(path), zone_identifier(source))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use std::path::Path;

    pub fn mark(_: &Path, _: &str) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("agenthub-mark-{}-{name}", std::process::id()));
        std::fs::write(&path, b"#!/bin/sh\necho hi\n").expect("write the test file");
        path
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_marked_file_carries_the_quarantine_attribute() {
        let path = temp_file("tool.sh");
        mark_from_internet(&path, "https://hub.example.test/api/turns/t1/files.zip").expect("mark");
        let value = imp::read(&path).expect("read the attribute back");
        std::fs::remove_file(&path).expect("cleanup");
        assert!(value.starts_with("0081;"), "{value}");
        assert!(value.contains(";AgentHub;"), "{value}");
    }

    #[cfg(windows)]
    #[test]
    fn a_marked_file_carries_the_internet_zone() {
        let path = temp_file("tool.exe");
        mark_from_internet(&path, "https://hub.example.test/api/turns/t1/files.zip").expect("mark");
        let zone = std::fs::read_to_string(imp::stream(&path)).expect("read the stream back");
        std::fs::remove_file(&path).expect("cleanup");
        assert!(zone.contains("ZoneId=3"), "{zone}");
        assert!(zone.contains("HostUrl=https://hub.example.test/api/turns/t1/files.zip"), "{zone}");
    }
}
