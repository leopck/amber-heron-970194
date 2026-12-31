//! Starting AgentHub when the person signs in to the computer. Off until switched on in Settings. The Mac uses
//! SMAppService (the app appears under Login Items in System Settings); Windows a value named `AgentHub` in the
//! current user's Run key, which starts the app with `--background` so that only the tray icon appears.

#[derive(Debug, thiserror::Error)]
#[error("start at sign-in: {0}")]
pub struct AutostartError(String);

/// Whether macOS launched this process as a login item; then the app starts without opening its window.
#[cfg(target_os = "macos")]
pub fn launched_at_login() -> bool {
    use objc2_foundation::NSAppleEventManager;
    /// Four-character codes of the Apple Event Manager: `oapp` (open application), `prdt` (its property data) and
    /// `lgit` (launched as a login item).
    const OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
    const PROPERTY_DATA: u32 = u32::from_be_bytes(*b"prdt");
    const LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");
    let Some(event) = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent() else { return false };
    event.eventID() == OPEN_APPLICATION
        && event.paramDescriptorForKeyword(PROPERTY_DATA).is_some_and(|data| data.enumCodeValue() == LOGIN_ITEM)
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    use super::AutostartError;

    fn service() -> objc2::rc::Retained<SMAppService> {
        // SAFETY: a class method without arguments, available since macOS 13, the app's minimum.
        unsafe { SMAppService::mainAppService() }
    }

    pub fn is_enabled() -> Result<bool, AutostartError> {
        // SAFETY: reads the registration state; no side effects.
        let status = unsafe { service().status() };
        Ok(status == SMAppServiceStatus::Enabled || status == SMAppServiceStatus::RequiresApproval)
    }

    pub fn set_enabled(on: bool) -> Result<(), AutostartError> {
        let service = service();
        // SAFETY: (un)registers this app bundle as a login item; fails with an NSError outside an app bundle.
        let result = unsafe { if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
        result.map_err(|e| AutostartError(e.localizedDescription().to_string()))
    }
}

#[cfg(windows)]
mod platform {
    use super::AutostartError;
    use crate::shell::registry;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// The installer's uninstaller removes this value too (packaging/windows/agenthub.iss).
    const VALUE: &str = "AgentHub";

    fn command() -> Result<String, AutostartError> {
        let exe = std::env::current_exe().map_err(|e| AutostartError(e.to_string()))?;
        Ok(format!("\"{}\" --background", exe.display()))
    }

    pub fn is_enabled() -> Result<bool, AutostartError> {
        let stored = registry::get(RUN_KEY, VALUE).map_err(|e| AutostartError(e.to_string()))?;
        Ok(stored.is_some_and(|stored| command().is_ok_and(|ours| stored.eq_ignore_ascii_case(&ours))))
    }

    pub fn set_enabled(on: bool) -> Result<(), AutostartError> {
        let result = if on { registry::set(RUN_KEY, VALUE, &command()?) } else { registry::delete(RUN_KEY, VALUE) };
        result.map_err(|e| AutostartError(e.to_string()))
    }
}

pub use platform::{is_enabled, set_enabled};
