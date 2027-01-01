//! What the live test asks the operating system and the stand-in server directly: pictures of the screen, a second
//! start of the app, and plain HTTP to the stand-in's test routes.

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use url::Url;

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Saves a picture of the whole screen as `<dir>/<name>.png` with the system's own tool.
pub fn picture(dir: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("{name}.png"));
    let status = picture_command(&path).status().map_err(|e| format!("taking a picture: {e}"))?;
    if !status.success() {
        return Err(format!("taking a picture ended with {status}"));
    }
    println!("picture {}", path.display());
    Ok(path)
}

#[cfg(target_os = "macos")]
fn picture_command(path: &Path) -> Command {
    let mut command = Command::new("/usr/sbin/screencapture");
    command.arg("-x").arg(path);
    command
}

#[cfg(windows)]
fn picture_command(path: &Path) -> Command {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
         $s = [System.Windows.Forms.SystemInformation]::VirtualScreen; \
         $b = New-Object System.Drawing.Bitmap $s.Width, $s.Height; \
         [System.Drawing.Graphics]::FromImage($b).CopyFromScreen($s.Left, $s.Top, 0, 0, $b.Size); \
         $b.Save('{}')",
        path.display().to_string().replace('\'', "''")
    );
    let mut command = Command::new("powershell");
    command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    command
}

/// Starts AgentHub a second time as the person would (`open -n` of the bundle on the Mac, the exe on Windows) and
/// waits for that second start to end. Returns its exit status.
pub fn start_again() -> Result<std::process::ExitStatus, String> {
    second_start_command()?.status().map_err(|e| format!("starting AgentHub again: {e}"))
}

#[cfg(target_os = "macos")]
fn second_start_command() -> Result<Command, String> {
    let bundle = objc2_foundation::NSBundle::mainBundle().bundlePath().to_string();
    if !bundle.ends_with(".app") {
        return Err(format!("the live test must run from AgentHub.app, not {bundle}"));
    }
    let mut command = Command::new("/usr/bin/open");
    command.args(["-n", "-W", &bundle]);
    Ok(command)
}

#[cfg(windows)]
fn second_start_command() -> Result<Command, String> {
    Ok(Command::new(std::env::current_exe().map_err(|e| e.to_string())?))
}

/// How many AgentHub processes run now, as the system lists processes (the Mac). LaunchServices' own list of
/// running apps is not used: it is updated asynchronously and once missed this very process.
#[cfg(target_os = "macos")]
pub fn running_instances() -> Result<usize, String> {
    // -a: macOS' pgrep leaves out its own ancestors otherwise, and this process is one.
    let output = Command::new("/usr/bin/pgrep").args(["-a", "-x", "AgentHub"]).output().map_err(|e| format!("pgrep: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).lines().count())
}

/// An answer of the stand-in.
pub struct Answer {
    pub status: u16,
    pub body: String,
}

/// One HTTP/1.1 request to the stand-in on this computer (its test routes answer only there).
pub fn request(server: &Url, method: &str, path: &str, cookie: Option<&str>, json: Option<&str>) -> Result<Answer, String> {
    let host = server.host_str().ok_or("the server has no host")?;
    let port = server.port_or_known_default().ok_or("the server has no port")?;
    let mut stream = TcpStream::connect((host, port)).map_err(|e| format!("connecting to {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(HTTP_TIMEOUT)).map_err(|e| e.to_string())?;
    let body = json.unwrap_or("");
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    if json.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    if let Some(cookie) = cookie {
        head.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    if let Ok(key) = std::env::var("STANDIN_APP_KEY") {
        head.push_str(&format!("X-AgentHub-App-Key: {key}\r\n"));
    }
    stream.write_all(format!("{head}\r\n{body}").as_bytes()).map_err(|e| e.to_string())?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).map_err(|e| e.to_string())?;
    let status = answer.split(' ').nth(1).and_then(|code| code.parse().ok()).ok_or("not an HTTP answer")?;
    let body = answer.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default();
    Ok(Answer { status, body })
}

/// The `id` of a JSON object, as the stand-in answers /standin/notify.
pub fn id_of(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get("id")?.as_str().map(str::to_owned)
}

/// Whether gpui lays a window out for the size the system gives it: a size report gpui refused leaves them apart
/// until the next resize (content cut off or buttons outside the window).
pub fn layout_matches_window(window: &gpui::Window) -> Result<(), String> {
    let native = native_content_size(window)?;
    let laid_out = window.viewport_size();
    let (width, height) = (f32::from(laid_out.width), f32::from(laid_out.height));
    let close = (width - native.0).abs() <= 1.0 && (height - native.1).abs() <= 1.0;
    expect_close(close, &format!("gpui lays out {width}×{height}, the system's window is {}×{}", native.0, native.1))
}

fn expect_close(close: bool, otherwise: &str) -> Result<(), String> {
    if close { Ok(()) } else { Err(otherwise.to_owned()) }
}

fn native_handle(window: &gpui::Window) -> Result<raw_window_handle::RawWindowHandle, String> {
    raw_window_handle::HasWindowHandle::window_handle(window).map(|h| h.as_raw()).map_err(|e| format!("no native window: {e}"))
}

/// The content area in logical pixels, as AppKit has it.
#[cfg(target_os = "macos")]
fn native_content_size(window: &gpui::Window) -> Result<(f32, f32), String> {
    let raw_window_handle::RawWindowHandle::AppKit(handle) = native_handle(window)? else { return Err("not an AppKit window".into()) };
    // SAFETY: the view belongs to an open gpui window, asked on the UI thread; `bounds` returns its rectangle.
    let bounds: objc2_foundation::NSRect = unsafe {
        let view: &objc2::runtime::AnyObject = handle.ns_view.cast().as_ref();
        objc2::msg_send![view, bounds]
    };
    Ok((bounds.size.width as f32, bounds.size.height as f32))
}

/// The client area in logical pixels, as Windows has it.
#[cfg(windows)]
fn native_content_size(window: &gpui::Window) -> Result<(f32, f32), String> {
    let raw_window_handle::RawWindowHandle::Win32(handle) = native_handle(window)? else { return Err("not a Win32 window".into()) };
    let mut rect = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: the handle is an open window's and `rect` is a valid out pointer.
    if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(handle.hwnd.get() as _, &mut rect) } == 0 {
        return Err("GetClientRect failed".into());
    }
    let scale = window.scale_factor();
    Ok(((rect.right - rect.left) as f32 / scale, (rect.bottom - rect.top) as f32 / scale))
}
