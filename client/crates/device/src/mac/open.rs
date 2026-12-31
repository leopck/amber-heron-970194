use std::process::Command;

use crate::error::{DeviceError, Result};
use crate::platform::OpenTarget;

/// Launch Services' own command: it finds apps by name the way Spotlight does and opens addresses in the default
/// browser. Arguments go to it directly, never through a shell, and `OpenTarget` already refused anything that could
/// read as an option or a path.
const OPEN: &str = "/usr/bin/open";

pub(super) fn open(target: &OpenTarget) -> Result<()> {
    let output = match target {
        OpenTarget::App(name) => Command::new(OPEN).arg("-a").arg(name).output(),
        OpenTarget::Web(url) => Command::new(OPEN).arg(url.as_str()).output(),
    }
    .map_err(|e| DeviceError::os("open", e))?;
    if output.status.success() {
        return Ok(());
    }
    match target {
        OpenTarget::App(name) => Err(DeviceError::AppNotFound(name.clone())),
        OpenTarget::Web(_) => Err(DeviceError::os(
            "open",
            String::from_utf8_lossy(&output.stderr).trim(),
        )),
    }
}
