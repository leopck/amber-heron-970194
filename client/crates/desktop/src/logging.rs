//! The app's log file: warnings and errors of the app and its libraries, connection changes, and panics with their
//! place, so a failure on someone's computer can be looked at afterwards.
//!
//! Lines are formatted and redacted on the thread that logs, then written by a thread of their own, so logging never
//! waits for the disk on the drawing thread. Two files of [`MAX_FILE_BYTES`] at most: `agenthub.log` and the one
//! before it, `agenthub.1.log`.
//!
//! Never in the file: passwords, cookies, the app key, tokens, message or answer text, screen content. Log calls are
//! written not to carry them; [`redact`] also cuts every web address to scheme and host and blanks secret-looking
//! values, in case an error message from a library carries one.

use std::{
    borrow::Cow,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        LazyLock, OnceLock,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::Duration,
};

use log::{Level, LevelFilter, Log, Metadata, Record};
use regex::Regex;

/// The target of connection changes, logged at info level; everything else is logged from warnings up.
pub const CONNECTION_TARGET: &str = "agenthub::connection";
/// Size at which the file is moved aside and a new one started.
const MAX_FILE_BYTES: u64 = 1 << 20;
const FILE_NAME: &str = "agenthub.log";
const PREVIOUS_FILE_NAME: &str = "agenthub.1.log";
/// Lines waiting for the writing thread; beyond this they are dropped rather than making anyone wait.
const QUEUE_LINES: usize = 1024;
/// How long a panic waits for its line to be on disk before the process goes on to end.
const PANIC_FLUSH_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("no folder for the log file on this system")]
    NoFolder,
    #[error("opening the log file {0}: {1}")]
    Open(PathBuf, std::io::Error),
    #[error("a logger is already installed")]
    AlreadyInstalled,
}

static LOG_FILE: OnceLock<PathBuf> = OnceLock::new();

/// The file the app logs to, once [`install`]ed.
pub fn log_file() -> Option<&'static Path> {
    LOG_FILE.get().map(PathBuf::as_path)
}

/// Where the log files go: `<data dir>/logs` for a run with its own data folder, otherwise the system's place for an
/// app's logs (`~/Library/Logs/AgentHub` on the Mac, `%LOCALAPPDATA%\AgentHub\logs` on Windows).
pub fn folder(data_dir: Option<&Path>) -> Result<PathBuf, LoggingError> {
    if let Some(data_dir) = data_dir {
        return Ok(data_dir.join("logs"));
    }
    if cfg!(target_os = "macos") {
        return dirs::home_dir().map(|home| home.join("Library/Logs/AgentHub")).ok_or(LoggingError::NoFolder);
    }
    dirs::data_local_dir().map(|local| local.join("AgentHub").join("logs")).ok_or(LoggingError::NoFolder)
}

/// Logs to a file in `folder` from now on, panics included. Debug builds also print each line on stderr.
pub fn install(folder: &Path) -> Result<(), LoggingError> {
    let sink = LogSink::open(folder, MAX_FILE_BYTES)?;
    let path = sink.path.clone();
    let logger = FileLogger { sink: sink.clone() };
    log::set_boxed_logger(Box::new(logger)).map_err(|_| LoggingError::AlreadyInstalled)?;
    log::set_max_level(LevelFilter::Info);
    install_panic_hook(sink);
    // Only the first install reaches here: `set_boxed_logger` refuses a second.
    let _ = LOG_FILE.set(path);
    Ok(())
}

/// Which of `secrets` appear in the log files (current and previous), after writing what is queued. For live tests,
/// which know the secrets they used: none may be there.
#[cfg(debug_assertions)]
pub fn secrets_in_log_files<'a>(secrets: &[&'a str]) -> std::io::Result<Vec<&'a str>> {
    log::logger().flush();
    // No file would make every secret look absent.
    let current = log_file().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no log file is installed"))?;
    let mut written = std::fs::read_to_string(current)?;
    if let Some(previous) = current.parent().map(|folder| folder.join(PREVIOUS_FILE_NAME))
        && previous.exists()
    {
        written.push_str(&std::fs::read_to_string(previous)?);
    }
    Ok(secrets.iter().copied().filter(|secret| !secret.is_empty() && written.contains(secret)).collect())
}

/// Whether a record of `level` from `target` goes into the file.
fn is_logged(level: Level, target: &str) -> bool {
    level <= Level::Warn || (level == Level::Info && target == CONNECTION_TARGET)
}

/// gpui's warnings about fonts it looks for and does not need at start (a probe font that is never installed,
/// duplicate system fonts): debug-level news that would open every log file.
fn is_font_noise(level: Level, target: &str, message: &str) -> bool {
    level == Level::Warn && target.starts_with("gpui") && target.ends_with("text_system") && message.contains("font")
}

struct FileLogger {
    sink: LogSink,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        is_logged(metadata.level(), metadata.target())
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        if is_font_noise(record.level(), record.target(), &message) {
            return;
        }
        self.sink.send(format_line(record.level(), record.target(), &message));
    }

    fn flush(&self) {
        self.sink.flush(PANIC_FLUSH_WAIT);
    }
}

/// A line of the file: when, and what (level, app version, module, message), kept apart so repeats of the same
/// thing can be told apart from their times.
struct LogLine {
    time: String,
    body: String,
}

impl LogLine {
    fn text(&self) -> String {
        format!("{} {}\n", self.time, self.body)
    }
}

/// One line: UTC time, level, app version, module, and the redacted message on a single line.
fn format_line(level: Level, target: &str, message: &str) -> LogLine {
    let now = time::OffsetDateTime::now_utc();
    let time = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond(),
    );
    let message = redact(message).replace('\n', "\\n");
    LogLine { time, body: format!("{level:<5} {} {target}: {message}", env!("CARGO_PKG_VERSION")) }
}

/// Web addresses with their scheme, optional sign-in and host, and whatever path or query follows.
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(https?|wss?)://(?:[^\s/?#@]*@)?([^\s/?#\x22'<>)\]]+)[^\s\x22'<>)\]]*").expect("a valid pattern"));
/// A value after a name that says it is a secret: `password=…`, `"token": "…"`, `Cookie: …`.
static SECRET_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(\b[a-z_-]*(?:password|passwd|token|secret|cookie|authorization|app[_-]?key|api[_-]?key|session)"?\s*[:=]\s*)("[^"]*"|[^\s,;&}]+)"#,
    )
    .expect("a valid pattern")
});
static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bbearer\s+\S+").expect("a valid pattern"));

/// `message` without what must not be in the log file: addresses cut to scheme and host, secret values blanked.
pub fn redact(message: &str) -> Cow<'_, str> {
    // The bearer token first: the `Authorization:` rule would blank only the word "Bearer".
    let rules: [(&Regex, &str); 3] = [(&BEARER, "Bearer [redacted]"), (&ADDRESS, "$1://$2"), (&SECRET_VALUE, "$1[redacted]")];
    let mut text = Cow::Borrowed(message);
    for (pattern, replacement) in rules {
        if let Cow::Owned(changed) = pattern.replace_all(&text, replacement) {
            text = Cow::Owned(changed);
        }
    }
    text
}

enum Message {
    Line(LogLine),
    /// Answers once every line before it is written.
    Flush(SyncSender<()>),
}

/// The sending end of the writing thread.
#[derive(Clone)]
struct LogSink {
    lines: SyncSender<Message>,
    path: PathBuf,
}

impl LogSink {
    /// Opens `folder`'s log file and starts the thread that writes to it.
    fn open(folder: &Path, max_bytes: u64) -> Result<Self, LoggingError> {
        std::fs::create_dir_all(folder).map_err(|e| LoggingError::Open(folder.to_owned(), e))?;
        let file = RotatingFile::open(folder, max_bytes)?;
        let path = file.path.clone();
        let (lines, received) = mpsc::sync_channel(QUEUE_LINES);
        std::thread::Builder::new()
            .name("log file".into())
            .spawn(move || write_lines(file, received))
            .map_err(|e| LoggingError::Open(path.clone(), e))?;
        Ok(Self { lines, path })
    }

    /// Queues `line`; drops it when the queue is full, so the caller never waits.
    fn send(&self, line: LogLine) {
        match self.lines.try_send(Message::Line(line)) {
            Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Waits up to `wait` for the lines queued so far to be written.
    fn flush(&self, wait: Duration) {
        let (done, finished) = mpsc::sync_channel(1);
        if self.lines.try_send(Message::Flush(done)).is_ok() {
            let _ = finished.recv_timeout(wait);
        }
    }
}

fn write_lines(file: RotatingFile, received: Receiver<Message>) {
    let mut writer = CollapsingWriter { file, last: None, repeats: 0 };
    for message in received {
        match message {
            Message::Line(line) => writer.write(line),
            Message::Flush(done) => {
                writer.end_run();
                let _ = done.send(());
            }
        }
    }
}

/// Writes lines, a run of identical ones (times aside) as its first line and a count once the run ends, so one
/// fault repeating thousands of times cannot push everything else out of the files.
struct CollapsingWriter {
    file: RotatingFile,
    last: Option<LogLine>,
    /// Lines like `last` left out since it was written.
    repeats: u64,
}

impl CollapsingWriter {
    fn write(&mut self, line: LogLine) {
        if self.last.as_ref().is_some_and(|last| last.body == line.body) {
            self.repeats += 1;
            self.last = Some(line);
            return;
        }
        self.end_run();
        self.emit(&line.text());
        self.last = Some(line);
    }

    /// Writes how often the last line repeated, if it did.
    fn end_run(&mut self) {
        let Some(last) = self.last.as_ref().filter(|_| self.repeats > 0) else { return };
        let note = format!("{} {} (repeated {} more times)\n", last.time, last.body, self.repeats);
        self.repeats = 0;
        self.emit(&note);
    }

    fn emit(&mut self, text: &str) {
        if cfg!(debug_assertions) {
            eprint!("{text}");
        }
        self.file.write_line(text);
    }
}

/// `agenthub.log`, moved to `agenthub.1.log` (replacing it) when the next line would take it past `max_bytes`.
struct RotatingFile {
    path: PathBuf,
    previous: PathBuf,
    file: File,
    written: u64,
    max_bytes: u64,
}

impl RotatingFile {
    fn open(folder: &Path, max_bytes: u64) -> Result<Self, LoggingError> {
        let path = folder.join(FILE_NAME);
        let file = append_to(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { previous: folder.join(PREVIOUS_FILE_NAME), path, file, written, max_bytes })
    }

    /// Writes `line`; a failing disk loses the line, as there is nowhere left to report it.
    fn write_line(&mut self, line: &str) {
        if self.written > 0 && self.written + line.len() as u64 > self.max_bytes {
            self.rotate();
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.written += line.len() as u64;
        }
    }

    fn rotate(&mut self) {
        if std::fs::rename(&self.path, &self.previous).is_err() {
            return;
        }
        if let Ok(file) = append_to(&self.path) {
            self.file = file;
            self.written = 0;
        }
    }
}

fn append_to(path: &Path) -> Result<File, LoggingError> {
    OpenOptions::new().create(true).append(true).open(path).map_err(|e| LoggingError::Open(path.to_owned(), e))
}

/// Writes every panic, with its place, to the log file before the usual panic output.
fn install_panic_hook(sink: LogSink) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record_panic(&sink, info);
        previous(info);
    }));
}

fn record_panic(sink: &LogSink, info: &std::panic::PanicHookInfo) {
    let place = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_else(|| "an unknown place".into());
    let payload = info.payload();
    let what = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let thread = std::thread::current();
    let message = format!("thread '{}' panicked at {place}: {what}", thread.name().unwrap_or("unnamed"));
    sink.send(format_line(Level::Error, "panic", &message));
    sink.flush(PANIC_FLUSH_WAIT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(time: &str, body: &str) -> LogLine {
        LogLine { time: time.into(), body: body.into() }
    }

    fn temp_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("agenthub-log-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn addresses_keep_only_scheme_and_host() {
        let line = "GET https://person:pw@example.invalid:8443/api/turns?token=abc failed; wss://example.invalid/device/ws closed";
        assert_eq!(redact(line), "GET https://example.invalid:8443 failed; wss://example.invalid closed");
    }

    #[test]
    fn secret_values_are_blanked() {
        let line = r#"password=hunter2 {"token": "t0k", "appKey":"k3y"} Cookie: CF_Authorization=abc; Authorization: Bearer xyz"#;
        let redacted = redact(line);
        for secret in ["hunter2", "t0k", "k3y", "abc", "xyz"] {
            assert!(!redacted.contains(secret), "{secret} is in {redacted}");
        }
        assert!(!redact("access_token=abc123").contains("abc123"));
        assert_eq!(redact("the device link is online"), "the device link is online");
        assert_eq!(redact("CloudflareChallenge { app_key_sent: true }"), "CloudflareChallenge { app_key_sent: true }");
    }

    #[test]
    fn only_warnings_errors_and_connection_changes_are_logged() {
        assert!(is_logged(Level::Error, "agenthub_core::http"));
        assert!(is_logged(Level::Warn, "agenthub::chat::page"));
        assert!(is_logged(Level::Info, CONNECTION_TARGET));
        assert!(!is_logged(Level::Info, "agenthub::chat::library"));
        assert!(!is_logged(Level::Debug, CONNECTION_TARGET));
    }

    #[test]
    fn a_full_file_moves_aside_and_at_most_two_are_kept() {
        let folder = temp_folder("rotation");
        let sink = LogSink::open(&folder, 100).expect("log file");
        for n in 0..30 {
            sink.send(line("T", &format!("line {n:02} with some padding to fill")));
        }
        sink.flush(Duration::from_secs(5));
        let current = std::fs::read_to_string(folder.join(FILE_NAME)).expect("current file");
        let previous = std::fs::read_to_string(folder.join(PREVIOUS_FILE_NAME)).expect("previous file");
        assert!(current.len() <= 100 && previous.len() <= 100, "{} and {} bytes", current.len(), previous.len());
        assert!(current.ends_with("line 29 with some padding to fill\n"), "the newest line is in the current file");
        assert!(previous.contains("line 27"), "the file before holds the lines just before");
        let files = std::fs::read_dir(&folder).expect("folder").count();
        assert_eq!(files, 2);
        std::fs::remove_dir_all(&folder).ok();
    }

    #[test]
    fn a_run_of_identical_lines_is_written_once_with_its_count() {
        let folder = temp_folder("repeats");
        let sink = LogSink::open(&folder, MAX_FILE_BYTES).expect("log file");
        sink.send(line("T1", "ERROR 0.1.0 gpui: already borrowed"));
        for n in 2..=500 {
            sink.send(line(&format!("T{n}"), "ERROR 0.1.0 gpui: already borrowed"));
        }
        sink.send(line("T501", "WARN  0.1.0 agenthub: something else"));
        sink.send(line("T502", "WARN  0.1.0 agenthub: something else"));
        sink.flush(Duration::from_secs(5));
        let written = std::fs::read_to_string(folder.join(FILE_NAME)).expect("log file");
        assert_eq!(
            written,
            "T1 ERROR 0.1.0 gpui: already borrowed\n\
             T500 ERROR 0.1.0 gpui: already borrowed (repeated 499 more times)\n\
             T501 WARN  0.1.0 agenthub: something else\n\
             T502 WARN  0.1.0 agenthub: something else (repeated 1 more times)\n",
            "a different line and a flush end a run"
        );
        std::fs::remove_dir_all(&folder).ok();
    }

    #[test]
    fn gpuis_start_up_font_warnings_stay_out() {
        let probe = "failed to load font Font { family: \"gpui-kit-font-that-is-not-installed\" }: no font found";
        assert!(is_font_noise(Level::Warn, "gpui::text_system", probe));
        assert!(is_font_noise(Level::Warn, "gpui_platform_apple::text_system", "skipping duplicate font \"System Font\""));
        assert!(!is_font_noise(Level::Error, "gpui::text_system", probe), "errors stay");
        assert!(!is_font_noise(Level::Warn, "gpui::window", "the font atlas is full"), "other gpui warnings stay");
    }

    #[test]
    fn a_panic_is_written_with_its_place_before_the_process_goes_on() {
        let folder = temp_folder("panic");
        let sink = LogSink::open(&folder, MAX_FILE_BYTES).expect("log file");
        let previous = std::panic::take_hook();
        let hook_sink = sink.clone();
        std::panic::set_hook(Box::new(move |info| record_panic(&hook_sink, info)));
        let panicked = std::panic::catch_unwind(|| panic!("the store broke, token=s3cret"));
        std::panic::set_hook(previous);
        assert!(panicked.is_err());
        let written = std::fs::read_to_string(folder.join(FILE_NAME)).expect("log file");
        assert!(written.contains("ERROR"), "{written}");
        assert!(written.contains("panicked at") && written.contains("logging.rs:"), "the place is written: {written}");
        assert!(written.contains("the store broke") && !written.contains("s3cret"), "{written}");
        std::fs::remove_dir_all(&folder).ok();
    }
}
