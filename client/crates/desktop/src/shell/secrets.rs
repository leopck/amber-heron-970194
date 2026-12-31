//! Where the login cookies live: the Keychain on the Mac, Credential Manager on Windows. Each server gets its own
//! entries, so signing in to a second server never sends the first one's cookies.

use std::sync::Arc;

use agenthub_core::{Error, FileSecretStore, Result, SecretStore};
use url::Url;

/// The service name of the Keychain items and the prefix of the Credential Manager entries.
const SERVICE: &str = "AgentHub";

/// The secret store for `server`: the system's, or owner-only files below `files_dir` when the app was started
/// with a data directory of its own (`--data-dir`), which keeps development and test runs out of the Keychain.
pub fn store_for(server: &Url, files_dir: Option<&std::path::Path>) -> Arc<dyn SecretStore> {
    match files_dir {
        Some(dir) => Arc::new(FileSecretStore::new(dir.join(origin_slug(server)))),
        None => Arc::new(SystemSecretStore { scope: server.origin().ascii_serialization() }),
    }
}

/// A file-name-safe name for a server's origin, such as `https_hub.example.invalid_443`.
pub fn origin_slug(server: &Url) -> String {
    let port = server.port_or_known_default().unwrap_or(0);
    let raw = format!("{}_{}_{port}", server.scheme(), server.host_str().unwrap_or("none"));
    raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

/// The Keychain or Credential Manager, with one entry per server origin and key.
struct SystemSecretStore {
    scope: String,
}

impl SystemSecretStore {
    fn account(&self, key: &str) -> String {
        format!("{} {key}", self.scope)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    use super::{Error, Result, SERVICE};

    /// `errSecItemNotFound` of Security.framework.
    const ITEM_NOT_FOUND: i32 = -25300;

    fn keychain_error(e: security_framework::base::Error) -> Error {
        Error::Io(format!("Keychain: {e}"))
    }

    pub fn get(account: &str) -> Result<Option<String>> {
        match get_generic_password(SERVICE, account) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| Error::Io("Keychain: the saved login is not text".into())),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(keychain_error(e)),
        }
    }

    pub fn set(account: &str, value: &str) -> Result<()> {
        set_generic_password(SERVICE, account, value.as_bytes()).map_err(keychain_error)
    }

    pub fn delete(account: &str) -> Result<()> {
        match delete_generic_password(SERVICE, account) {
            Err(e) if e.code() != ITEM_NOT_FOUND => Err(keychain_error(e)),
            _ => Ok(()),
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    use super::{Error, Result, SERVICE};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn target(account: &str) -> Vec<u16> {
        wide(&format!("{SERVICE}/{account}"))
    }

    fn last_error(action: &str) -> Error {
        // SAFETY: reads the calling thread's last-error value.
        let code = unsafe { GetLastError() };
        Error::Io(format!("Credential Manager: {action} failed with error {code}"))
    }

    pub fn get(account: &str) -> Result<Option<String>> {
        let target = target(account);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is NUL-terminated; on success Windows hands over a buffer that CredFree releases.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            // SAFETY: as above.
            return if unsafe { GetLastError() } == ERROR_NOT_FOUND { Ok(None) } else { Err(last_error("reading the login")) };
        }
        // SAFETY: `credential` points at a valid CREDENTIALW whose blob has `CredentialBlobSize` bytes.
        let bytes = unsafe {
            let credential = &*credential;
            std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize).to_vec()
        };
        // SAFETY: the buffer came from CredReadW and is released once.
        unsafe { CredFree(credential.cast()) };
        String::from_utf8(bytes).map(Some).map_err(|_| Error::Io("Credential Manager: the saved login is not text".into()))
    }

    pub fn set(account: &str, value: &str) -> Result<()> {
        let mut target = target(account);
        let mut user = wide(SERVICE);
        let mut blob = value.as_bytes().to_vec();
        let size = u32::try_from(blob.len()).map_err(|_| Error::Io("Credential Manager: the login is too long".into()))?;
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: size,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer in `credential` outlives the call.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(last_error("saving the login"));
        }
        Ok(())
    }

    pub fn delete(account: &str) -> Result<()> {
        let target = target(account);
        // SAFETY: `target` is NUL-terminated.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 && unsafe { GetLastError() } != ERROR_NOT_FOUND {
            return Err(last_error("removing the login"));
        }
        Ok(())
    }
}

impl SecretStore for SystemSecretStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        platform::get(&self.account(key))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        platform::set(&self.account(key), value)
    }

    fn delete(&self, key: &str) -> Result<()> {
        platform::delete(&self.account(key))
    }
}

/// Secrets in memory only, for tests: they must never touch the Keychain of the machine they run on.
#[cfg(test)]
#[derive(Default)]
pub struct MemorySecretStore {
    values: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
}

#[cfg(test)]
impl MemorySecretStore {
    pub fn keys(&self) -> Vec<String> {
        self.values.lock().unwrap().keys().cloned().collect()
    }
}

#[cfg(test)]
impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.values.lock().unwrap().get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.values.lock().unwrap().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_server_origin_gets_its_own_file_name() {
        let slug = |s: &str| origin_slug(&Url::parse(s).unwrap());
        assert_eq!(slug("https://hub.example.invalid/"), "https_hub.example.invalid_443");
        assert_eq!(slug("http://127.0.0.1:3000/"), "http_127.0.0.1_3000");
        assert_eq!(slug("http://[::1]:3000/"), "http____1__3000");
        assert_ne!(slug("https://hub.example.invalid/"), slug("http://hub.example.invalid/"));
    }

    #[test]
    fn file_secrets_of_two_servers_do_not_mix() {
        let dir = std::env::temp_dir().join(format!("agenthub-shell-secrets-{}", std::process::id()));
        let a = store_for(&Url::parse("https://a.example.invalid/").unwrap(), Some(&dir));
        let b = store_for(&Url::parse("https://b.example.invalid/").unwrap(), Some(&dir));
        a.set("session", "one").unwrap();
        assert_eq!(b.get("session").unwrap(), None);
        assert_eq!(a.get("session").unwrap().as_deref(), Some("one"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
