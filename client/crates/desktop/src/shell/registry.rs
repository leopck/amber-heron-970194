//! String values below HKEY_CURRENT_USER, for the start-at-sign-in entry and the notification sender's name.

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteKeyValueW, RegGetValueW, RegSetValueExW,
    },
};

#[derive(Debug, thiserror::Error)]
#[error("Windows registry, {action} {key}\\{name}: error {code}")]
pub struct RegistryError {
    action: &'static str,
    key: String,
    name: String,
    code: WIN32_ERROR,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn check(code: WIN32_ERROR, action: &'static str, key: &str, name: &str) -> Result<(), RegistryError> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(RegistryError { action, key: key.to_owned(), name: name.to_owned(), code })
    }
}

/// The text value `name` of `key`, or `None` when it does not exist.
pub fn get(key: &str, name: &str) -> Result<Option<String>, RegistryError> {
    let (key_w, name_w) = (wide(key), wide(name));
    let mut size: u32 = 0;
    // SAFETY: both strings are NUL-terminated; a null buffer asks only for the size.
    let code = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key_w.as_ptr(), name_w.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size)
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code, "reading", key, name)?;
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buffer` holds `size` bytes.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key_w.as_ptr(),
            name_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    check(code, "reading", key, name)?;
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Ok(Some(String::from_utf16_lossy(&buffer[..end])))
}

/// Sets the text value `name` of `key`, creating the key if needed.
pub fn set(key: &str, name: &str, value: &str) -> Result<(), RegistryError> {
    let (key_w, name_w, value_w) = (wide(key), wide(name), wide(value));
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: the strings are NUL-terminated and `handle` receives the opened key.
    let code = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    check(code, "opening", key, name)?;
    let bytes = u32::try_from(value_w.len() * 2).expect("registry strings are short");
    // SAFETY: `handle` is open; `value_w` has `bytes` bytes including its NUL.
    let code = unsafe { RegSetValueExW(handle, name_w.as_ptr(), 0, REG_SZ, value_w.as_ptr().cast(), bytes) };
    // SAFETY: closes the key opened above, once.
    unsafe { RegCloseKey(handle) };
    check(code, "writing", key, name)
}

/// Removes the value `name` of `key`; nothing happens when it does not exist.
pub fn delete(key: &str, name: &str) -> Result<(), RegistryError> {
    let (key_w, name_w) = (wide(key), wide(name));
    // SAFETY: both strings are NUL-terminated.
    let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key_w.as_ptr(), name_w.as_ptr()) };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(code, "removing", key, name)
}
