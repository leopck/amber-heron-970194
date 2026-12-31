//! What the app remembers between runs, in `settings.json` of its data directory. Secrets are not here; they are
//! in the Keychain or Credential Manager (see `secrets`).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use url::Url;

const FILE_NAME: &str = "settings.json";
const DEVICE_ID_LEN: usize = 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// This computer as other devices see it; the three fields of `crate::devices::DeviceSettings` plus its stable id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePreferences {
    pub id: String,
    pub name: String,
    pub allow_control: bool,
    pub allow_agents: bool,
}

impl DevicePreferences {
    fn new() -> Self {
        Self { id: new_device_id(), name: computer_name(), allow_control: false, allow_agents: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    /// The server of the last sign-in.
    pub server: Option<Url>,
    pub theme: ThemeChoice,
    /// The assistant shortcut as global-hotkey writes it (`shift+super+Space`); `None`: the default one.
    pub assistant_shortcut: Option<String>,
    pub device: DevicePreferences,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { server: None, theme: ThemeChoice::System, assistant_shortcut: None, device: DevicePreferences::new() }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PreferencesError {
    #[error("reading {path}: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("{path} is damaged: {source}")]
    Damaged { path: PathBuf, source: serde_json::Error },
    #[error("saving {path}: {source}")]
    Write { path: PathBuf, source: io::Error },
}

impl Preferences {
    /// The saved preferences, or new ones (with a new device id) on the first run.
    pub fn load(dir: &Path) -> Result<Self, PreferencesError> {
        let path = dir.join(FILE_NAME);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|source| PreferencesError::Damaged { path, source }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(PreferencesError::Read { path, source }),
        }
    }

    /// Replaces the file in one step, so a crash leaves either the old or the new preferences.
    pub fn save(&self, dir: &Path) -> Result<(), PreferencesError> {
        let path = dir.join(FILE_NAME);
        let temp = dir.join(format!("{FILE_NAME}.new"));
        let json = serde_json::to_vec_pretty(self).expect("preferences always serialize");
        fs::create_dir_all(dir)
            .and_then(|()| fs::write(&temp, json))
            .and_then(|()| fs::rename(&temp, &path))
            .map_err(|source| PreferencesError::Write { path, source })
    }
}

/// `DEVICE_ID_LEN` characters of `0-9a-z` from the process's random hasher keys (seeded by the OS) and the clock.
fn new_device_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut id = String::with_capacity(DEVICE_ID_LEN);
    let mut round = 0u64;
    while id.len() < DEVICE_ID_LEN {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u64(round);
        let mut bits = hasher.finish();
        for _ in 0..8 {
            if id.len() == DEVICE_ID_LEN {
                break;
            }
            id.push(ALPHABET[(bits % ALPHABET.len() as u64) as usize] as char);
            bits /= ALPHABET.len() as u64;
        }
        round += 1;
    }
    id
}

/// The name people know this computer by: the host name without `.local` on the Mac, `COMPUTERNAME` on Windows.
fn computer_name() -> String {
    let name = platform_computer_name().unwrap_or_default();
    let name = name.trim().trim_end_matches(".local");
    if name.is_empty() { "This computer".to_owned() } else { name.to_owned() }
}

#[cfg(unix)]
fn platform_computer_name() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is writable for its whole length; gethostname NUL-terminates on success.
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|&b| b == 0)?;
    String::from_utf8(buffer[..end].to_vec()).ok()
}

#[cfg(windows)]
fn platform_computer_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("agenthub-prefs-{name}-{}", std::process::id()))
    }

    #[test]
    fn first_run_starts_with_both_device_switches_off_and_a_new_id() {
        let dir = temp_dir("first");
        let preferences = Preferences::load(&dir).unwrap();
        assert!(!preferences.device.allow_control && !preferences.device.allow_agents);
        assert_eq!(preferences.theme, ThemeChoice::System);
        assert_eq!(preferences.device.id.len(), DEVICE_ID_LEN);
        assert!(preferences.device.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        assert_ne!(preferences.device.id, Preferences::default().device.id);
    }

    #[test]
    fn saved_preferences_come_back_unchanged() {
        let dir = temp_dir("roundtrip");
        let defaults = Preferences::default();
        let preferences = Preferences {
            server: Some(Url::parse("https://hub.example.invalid/").unwrap()),
            theme: ThemeChoice::Dark,
            assistant_shortcut: Some("shift+super+Space".into()),
            device: DevicePreferences { allow_agents: true, ..defaults.device },
        };
        preferences.save(&dir).unwrap();
        assert_eq!(Preferences::load(&dir).unwrap(), preferences);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_reported_not_replaced() {
        let dir = temp_dir("damaged");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FILE_NAME), b"{ not json").unwrap();
        assert!(matches!(Preferences::load(&dir), Err(PreferencesError::Damaged { .. })));
        fs::remove_dir_all(dir).unwrap();
    }
}
