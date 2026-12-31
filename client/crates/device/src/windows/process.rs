//! The name a person knows a process by: the description in its program file ("Google Chrome"), else the file's name.

use std::ffi::c_void;
use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, PWSTR};

/// The process that hosts the windows of Store apps; its own name says nothing about the app in front.
const STORE_APP_HOST: &str = "ApplicationFrameHost.exe";
/// Longest path `QueryFullProcessImageNameW` returns with long paths enabled.
const MAX_LONG_PATH: usize = 32_768;

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: the handle is closed before returning; the buffer's length is passed in and updated by the call.
    unsafe {
        let process: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = vec![0u16; MAX_LONG_PATH];
        let mut len = buffer.len() as u32;
        let named = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        named.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..len as usize],
        )))
    }
}

/// `FileDescription` from the version resource, in the first language the file lists.
fn file_description(path: &HSTRING) -> Option<String> {
    // SAFETY: `block` is as large as Windows asked for; VerQueryValueW returns pointers into it, read only while it lives,
    // with lengths in the units the documentation gives (bytes for the translation table, characters for strings).
    unsafe {
        let size = GetFileVersionInfoSizeW(path, None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(path, None, size, block.as_mut_ptr().cast()).ok()?;
        let block = block.as_ptr().cast::<c_void>();
        let (mut value, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
        if !VerQueryValueW(
            block,
            &HSTRING::from("\\VarFileInfo\\Translation"),
            &mut value,
            &mut len,
        )
        .as_bool()
            || len < 4
        {
            return None;
        }
        let [language, code_page] = *value.cast::<[u16; 2]>();
        let key = HSTRING::from(format!(
            "\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription"
        ));
        if !VerQueryValueW(block, &key, &mut value, &mut len).as_bool() || len == 0 {
            return None;
        }
        let text = std::slice::from_raw_parts(value.cast::<u16>(), len as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// When the process started, in 100-ns units since 1601. With the process id it names one process for good: ids are
/// reused, start times of the same id are not.
pub fn start_time(pid: u32) -> Option<u64> {
    // SAFETY: the handle is closed before returning; the out-parameters are locals.
    unsafe {
        let process: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let read = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        read.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/// The program file's name, e.g. `WindowsTerminal.exe`.
pub fn executable_name(pid: u32) -> Option<String> {
    Some(image_path(pid)?.file_name()?.to_string_lossy().into_owned())
}

/// The app's name for a person, or `None` for a Store app host or a process that cannot be inspected.
pub fn display_name(pid: u32) -> Option<String> {
    let path = image_path(pid)?;
    let file_name = path.file_name()?.to_string_lossy();
    if file_name.eq_ignore_ascii_case(STORE_APP_HOST) {
        return None;
    }
    file_description(&HSTRING::from(path.as_os_str()))
        .or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))
}
