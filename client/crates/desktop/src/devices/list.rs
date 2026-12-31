//! The person's devices as the Devices page lists them.
use agenthub_core::api::Device;
use agenthub_core::{Capability, Platform};

/// The server keeps at most this many characters of a device name.
pub const NAME_MAX_CHARS: usize = 60;

/// This computer first, then the devices that are online, then by name.
pub fn ordered<'a>(devices: &'a [Device], this_device: &str) -> Vec<&'a Device> {
    let mut list: Vec<&Device> = devices.iter().collect();
    list.sort_by_key(|d| (d.id != this_device, !d.online, d.name.to_lowercase()));
    list
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a name needs at least one character")]
    Empty,
    #[error("a name has at most {NAME_MAX_CHARS} characters")]
    TooLong,
}

/// A device name as the person typed it, without surrounding spaces and on one line.
pub fn valid_name(typed: &str) -> Result<String, NameError> {
    let name = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.chars().count() {
        0 => Err(NameError::Empty),
        n if n > NAME_MAX_CHARS => Err(NameError::TooLong),
        _ => Ok(name),
    }
}

pub fn platform_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Mac => "Mac",
        Platform::Windows => "Windows",
        Platform::Ios => "iPhone",
        Platform::Android => "Android",
        Platform::Other => "Other",
    }
}

/// What can be done with another device now: watch, and also control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reach {
    pub watch: bool,
    pub control: bool,
}

pub fn reach(device: &Device) -> Reach {
    let watch = device.online && device.allow_control && device.caps.contains(&Capability::Screen);
    Reach { watch, control: watch && device.caps.contains(&Capability::Input) }
}

/// "Online", or when it was last seen, relative to `now_ms` (both in milliseconds since 1970).
pub fn presence(device: &Device, now_ms: i64) -> String {
    if device.online {
        return "Online".to_owned();
    }
    let Some(seen) = device.last_seen else { return "Offline".to_owned() };
    let minutes = (now_ms - seen).max(0) / 60_000;
    match minutes {
        0 => "Last seen just now".to_owned(),
        1..=59 => format!("Last seen {minutes} min ago"),
        60..=1439 => format!("Last seen {} h ago", minutes / 60),
        1440..=2879 => "Last seen yesterday".to_owned(),
        _ => format!("Last seen {} days ago", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, online: bool) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            platform: Platform::Mac,
            caps: vec![Capability::Screen, Capability::Input],
            online,
            allow_control: online,
            allow_agents: false,
            last_seen: Some(0),
        }
    }

    #[test]
    fn this_computer_comes_first_then_online_devices_by_name() {
        let devices = [device("b", "beta", false), device("me", "zulu", true), device("a", "Alpha", true), device("c", "charlie", true)];
        let names: Vec<&str> = ordered(&devices, "me").iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["zulu", "Alpha", "charlie", "beta"]);
    }

    #[test]
    fn names_are_one_trimmed_line_of_bounded_length() {
        assert_eq!(valid_name("  Office\n PC "), Ok("Office PC".into()));
        assert_eq!(valid_name(" \t"), Err(NameError::Empty));
        assert_eq!(valid_name(&"x".repeat(61)), Err(NameError::TooLong));
        assert_eq!(valid_name(&"字".repeat(60)), Ok("字".repeat(60)));
    }

    #[test]
    fn a_device_without_allow_control_or_input_is_not_offered_for_control() {
        let mut d = device("a", "a", true);
        assert_eq!(reach(&d), Reach { watch: true, control: true });
        d.caps = vec![Capability::Screen];
        assert_eq!(reach(&d), Reach { watch: true, control: false });
        d.allow_control = false;
        assert_eq!(reach(&d), Reach { watch: false, control: false });
    }

    #[test]
    fn presence_says_how_long_ago() {
        let mut d = device("a", "a", false);
        d.last_seen = Some(1_000_000);
        assert_eq!(presence(&d, 1_000_000 + 5 * 60_000), "Last seen 5 min ago");
        assert_eq!(presence(&d, 1_000_000 + 3 * 3_600_000), "Last seen 3 h ago");
        d.online = true;
        assert_eq!(presence(&d, 0), "Online");
    }
}
