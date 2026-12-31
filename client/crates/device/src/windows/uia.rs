//! The app in front and its interactable elements, read with UI Automation. Each window is read with one
//! `FindAllBuildCache` call: the condition (interactable control types, not off screen) is evaluated inside the app and
//! every property comes back in that one cross-process request, instead of one round trip per element and property.
//!
//! UI Automation runs on a thread of its own in the multithreaded apartment, per-monitor DPI aware so bounds are
//! physical pixels, and with connection and transaction timeouts so an app that hangs costs seconds, not forever.

use std::sync::{Mutex, PoisonError, mpsc};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, VARIANT_FALSE, VARIANT_TRUE, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4, VariantClear};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_None, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ValueValuePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DC_HASDEFID, DM_GETDEFID, EnumWindows, GetClassNameW, GetDlgItem, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
};
use windows::core::BOOL;

use super::display::PhysicalPixels;
use super::elements::{UiaElement, control_type, is_pressable, raw_elements, without_access_key};
use super::process;
use crate::geometry::OsRect;
use crate::platform::{Focus, Foreground};

/// How long UI Automation waits for an app to answer before giving up on it.
const CONNECTION_TIMEOUT_MS: u32 = 2000;
const TRANSACTION_TIMEOUT_MS: u32 = 3000;
/// Longest window title passed on, in UTF-16 units.
const MAX_TITLE_UNITS: usize = 512;
/// The window class of standard Win32 dialogs, the only windows whose `DM_GETDEFID` is known to mean "default button".
const DIALOG_CLASS: &str = "#32770";
/// How long a dialog may take to name its default button; a hung app must not stall the agent.
const DIALOG_ANSWER_MS: u32 = 200;

#[derive(Debug, thiserror::Error)]
pub enum UiaError {
    #[error("UI Automation failed: {0}")]
    Com(#[from] windows::core::Error),
    #[error("the UI Automation thread could not start: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the UI Automation thread ended")]
    Ended,
}

/// Work for the UI Automation thread, given its session or the error that kept the session from opening.
type Job = Box<dyn FnOnce(Result<&Session, &windows::core::Error>) + Send>;

/// The UI Automation thread, started on first use and again if it ever ended.
#[derive(Default)]
pub struct Automation {
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
}

impl Automation {
    /// The app in front, its window title and its interactable elements on `display`, at most `limit`.
    pub fn foreground(&self, display: OsRect, limit: usize) -> Result<Foreground, UiaError> {
        self.run(move |session| session.foreground(display, limit))
    }

    /// The app in front and the buttons that Enter or Space would press there, read without walking any tree.
    pub fn focus(&self) -> Result<Focus, UiaError> {
        self.run(Session::focus)
    }

    /// Runs `work` on the UI Automation thread and waits for its answer.
    fn run<T: Send + 'static>(&self, work: impl FnOnce(&Session) -> Result<T, UiaError> + Send + 'static) -> Result<T, UiaError> {
        let (answer, answered) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |session| {
            let result = session.map_err(|error| UiaError::Com(error.clone())).and_then(work);
            // The asker may have given up; then nobody needs the answer.
            let _ = answer.send(result);
        });
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let sender = match jobs.as_ref() {
            Some(sender) => sender.clone(),
            None => jobs.insert(start_thread()?).clone(),
        };
        if sender.send(job).is_err() {
            *jobs = None;
            return Err(UiaError::Ended);
        }
        drop(jobs);
        answered.recv().map_err(|mpsc::RecvError| UiaError::Ended)?
    }
}

fn start_thread() -> Result<mpsc::Sender<Job>, UiaError> {
    let (sender, receiver) = mpsc::channel::<Job>();
    std::thread::Builder::new().name("agenthub-ui-automation".into()).spawn(move || automation_thread(&receiver))?;
    Ok(sender)
}

fn automation_thread(jobs: &mpsc::Receiver<Job>) {
    let _pixels = PhysicalPixels::enter();
    let session = Session::open();
    for job in jobs {
        job(session.as_ref());
    }
}

fn bool_variant(value: bool) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: writing the tag and the matching member of a zeroed VARIANT; no resources are owned.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = if value { VARIANT_TRUE } else { VARIANT_FALSE };
    }
    variant
}

fn i32_variant(value: i32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as in `bool_variant`.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = value;
    }
    variant
}

/// A cached string property, `None` when the element has none.
fn cached_string(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<String> {
    // SAFETY: the VARIANT is read according to its tag and cleared once, which frees its BSTR.
    unsafe {
        let mut value = element.GetCachedPropertyValue(property).ok()?;
        let inner = &value.Anonymous.Anonymous;
        let text = (inner.vt == VT_BSTR).then(|| inner.Anonymous.bstrVal.to_string());
        let _ = VariantClear(&mut value);
        text
    }
}

fn os_rect(rect: RECT) -> OsRect {
    OsRect { x: f64::from(rect.left), y: f64::from(rect.top), w: f64::from(rect.right - rect.left), h: f64::from(rect.bottom - rect.top) }
}

fn uia_element(element: &IUIAutomationElement) -> windows::core::Result<UiaElement> {
    // SAFETY: reads of properties that the cache request asked for.
    unsafe {
        Ok(UiaElement {
            control_type: element.CachedControlType()?.0,
            name: element.CachedName()?.to_string(),
            value: cached_string(element, UIA_ValueValuePropertyId),
            bounds: os_rect(element.CachedBoundingRectangle()?),
            enabled: element.CachedIsEnabled()?.as_bool(),
            offscreen: element.CachedIsOffscreen()?.as_bool(),
            focused: element.CachedHasKeyboardFocus()?.as_bool(),
            password: element.CachedIsPassword()?.as_bool(),
        })
    }
}

struct Session {
    automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    condition: IUIAutomationCondition,
}

impl Session {
    fn open() -> windows::core::Result<Self> {
        // SAFETY: COM is initialised for this thread, which lives as long as these objects.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let timeouts: IUIAutomation2 = windows::core::Interface::cast(&automation)?;
            timeouts.SetConnectionTimeout(CONNECTION_TIMEOUT_MS)?;
            timeouts.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS)?;
            let cache = Self::cache_request(&automation)?;
            let condition = Self::condition(&automation)?;
            Ok(Self { automation, cache, condition })
        }
    }

    /// Every property `uia_element` reads, and no live references to the elements: an answer is a snapshot.
    unsafe fn cache_request(automation: &IUIAutomation) -> windows::core::Result<IUIAutomationCacheRequest> {
        // SAFETY: calls on a valid automation object.
        unsafe {
            let cache = automation.CreateCacheRequest()?;
            for property in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_ValueValuePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsPasswordPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            cache.SetAutomationElementMode(AutomationElementMode_None)?;
            Ok(cache)
        }
    }

    /// Control elements of an interactable type that are on screen, evaluated inside the app.
    unsafe fn condition(automation: &IUIAutomation) -> windows::core::Result<IUIAutomationCondition> {
        // SAFETY: calls on a valid automation object; the VARIANTs own no resources.
        unsafe {
            let types = control_type::INTERACTABLE
                .iter()
                .map(|&id| automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &i32_variant(id)).map(Some))
                .collect::<windows::core::Result<Vec<_>>>()?;
            let interactable = automation.CreateOrConditionFromNativeArray(&types)?;
            let on_screen = automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &bool_variant(false))?;
            let visible_controls = automation.CreateAndCondition(&automation.ControlViewCondition()?, &on_screen)?;
            automation.CreateAndCondition(&visible_controls, &interactable)
        }
    }

    fn foreground(&self, display: OsRect, limit: usize) -> Result<Foreground, UiaError> {
        // SAFETY: plain query.
        let front = unsafe { GetForegroundWindow() };
        if front.is_invalid() {
            return Ok(Foreground::default());
        }
        let pid = window_process(front);
        let mut elements = Vec::new();
        for window in windows_on_top_of(front, pid) {
            // A window that closed meanwhile, or one this process may not read, adds nothing.
            if let Ok(found) = self.window_elements(window) {
                elements.extend(found);
            }
        }
        Ok(Foreground { app: pid.and_then(process::display_name), title: window_title(front), elements: raw_elements(elements, display, limit) })
    }

    fn focus(&self) -> Result<Focus, UiaError> {
        // SAFETY: plain query.
        let front = unsafe { GetForegroundWindow() };
        let pid = window_process(front);
        Ok(Focus {
            app: pid.and_then(process::display_name),
            executable: pid.and_then(process::executable_name),
            default_button: dialog_default_button(front),
            focused_button: self.focused_button(),
        })
    }

    /// The label of the focused element when Enter or Space would press it; one cached request.
    fn focused_button(&self) -> Option<String> {
        // SAFETY: calls on valid UI Automation objects of this thread, reading properties the cache request asked for.
        unsafe {
            let focused = self.automation.GetFocusedElementBuildCache(&self.cache).ok()?;
            if !is_pressable(focused.CachedControlType().ok()?.0) {
                return None;
            }
            Some(focused.CachedName().ok()?.to_string())
        }
    }

    fn window_elements(&self, window: HWND) -> windows::core::Result<Vec<UiaElement>> {
        // SAFETY: calls on valid UI Automation objects of this thread.
        unsafe {
            let root = self.automation.ElementFromHandle(window)?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &self.condition, &self.cache)?;
            let count = found.Length()?;
            let mut elements = Vec::with_capacity(count.max(0) as usize);
            for index in 0..count {
                if let Ok(element) = found.GetElement(index).and_then(|element| uia_element(&element)) {
                    elements.push(element);
                }
            }
            Ok(elements)
        }
    }
}

fn window_process(window: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out-parameter.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

/// The label of a standard dialog's default button, the one Enter presses. Other windows have no common way to say,
/// and a private message must not be sent to a window class that may give it another meaning.
fn dialog_default_button(window: HWND) -> Option<String> {
    if window.is_invalid() || class_name(window) != DIALOG_CLASS {
        return None;
    }
    let mut answer = 0usize;
    // SAFETY: DM_GETDEFID has no pointer parameters; the timeout keeps a hung dialog from blocking this thread.
    let sent = unsafe { SendMessageTimeoutW(window, DM_GETDEFID, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, DIALOG_ANSWER_MS, Some(&mut answer)) };
    let (high, id) = ((answer >> 16) & 0xFFFF, answer & 0xFFFF);
    if sent.0 == 0 || high != DC_HASDEFID as usize {
        return None;
    }
    // SAFETY: plain query for a child of the dialog.
    let button = unsafe { GetDlgItem(Some(window), id as i32) }.ok()?;
    window_title(button).map(|text| without_access_key(&text))
}

fn window_title(window: HWND) -> Option<String> {
    let mut buffer = [0u16; MAX_TITLE_UNITS];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetWindowTextW(window, &mut buffer) };
    let title = String::from_utf16_lossy(&buffer[..len.max(0) as usize]);
    (!title.trim().is_empty()).then_some(title)
}

struct WindowWalk {
    front: HWND,
    pid: Option<u32>,
    found: Vec<HWND>,
}

unsafe extern "system" fn collect_window(window: HWND, walk: LPARAM) -> BOOL {
    // SAFETY: `walk` is the WindowWalk that `windows_on_top_of` passed and keeps alive during EnumWindows.
    let walk = unsafe { &mut *(walk.0 as *mut WindowWalk) };
    if window == walk.front {
        walk.found.push(window);
        return false.into();
    }
    // SAFETY: plain query.
    if unsafe { IsWindowVisible(window) }.as_bool() && window_process(window) == walk.pid {
        walk.found.push(window);
    }
    true.into()
}

/// The visible top-level windows of the app in front that lie above its main window (its open menus, drop-downs and
/// dialogs), topmost first, followed by the main window itself. `EnumWindows` lists windows from the top down.
fn windows_on_top_of(front: HWND, pid: Option<u32>) -> Vec<HWND> {
    let mut walk = WindowWalk { front, pid, found: Vec::new() };
    // SAFETY: the callback only touches `walk`, which outlives the call. Stopping early makes EnumWindows report an
    // error that means nothing here.
    let _ = unsafe { EnumWindows(Some(collect_window), LPARAM(&mut walk as *mut WindowWalk as isize)) };
    if walk.found.last() != Some(&front) {
        walk.found.push(front);
    }
    walk.found
}
