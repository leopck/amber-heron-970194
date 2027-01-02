//! `--shell-live-test [app-key]` (debug builds): the app around the conversations on a real desktop, against the
//! stand-in server (client/ci/standin), run from the packaged app so the system sees AgentHub as it will:
//! - background: after the last window closes the process, its menu-bar/tray icon and the live connection stay; the
//!   tray's Open and a second start bring back the one window; Quit ends it,
//! - notifications with the window closed: a question, a finished answer and House news reach the system; opening
//!   one shows its conversation or the House and marks it read; none while a window is in front, none for one read
//!   elsewhere, none twice after a reconnect, and one read elsewhere is withdrawn after the next catch-up,
//! - the House opens in its own window signed in, sends outside links to the browser (caught, none opens), and its
//!   login is gone after signing out,
//! - start at sign-in registers and unregisters with the system,
//! - `app-key`: with Cloudflare's browser check in front (STANDIN_APP_KEY), signing in with the key works and the
//!   House window, whose web view cannot send the key, explains the check it meets.
//!
//! It shows windows, asks the system for notifications and login items and takes pictures of the screen, so it runs
//! only on a disposable machine (the CI runner): it refuses to start unless `AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner`
//! is set. Prints one line per check, adds them to the GitHub job summary, exits with 1 when a check failed, and
//! quits through the app's own Quit when all passed.
mod system;

use std::{
    io::Write,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use agenthub_core::{
    Client, ClientConfig, ConnectionState, FileSecretStore, SecretStore,
    api::{AccountChoice, NotificationFilter, NotificationStatus},
};
use gpui::{App, AsyncApp, WindowHandle};
use url::Url;

use super::{
    Session, SignInAttempt, autostart, house, notifications,
    notify::{self, Target},
    session::{self, Phase},
    single_instance::{self, Instance},
    tray::TrayAction,
    webview::{self, WebWindow},
};

const GATE: &str = "AGENTHUB_DEVICE_LIVE_TESTS";
const GATE_VALUE: &str = "disposable-runner";
/// The whole test; a hang fails it.
const LIMIT: Duration = Duration::from_secs(420);
/// How long the system may take to show, deliver or withdraw something, and how often to look.
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(200);
/// Long enough for a notification that should not come to have come.
const QUIET: Duration = Duration::from_secs(5);
/// Long enough for a window to draw before its picture is taken.
const SETTLE: Duration = Duration::from_millis(1200);
/// How long the Mac may take to grant provisional permission.
#[cfg(target_os = "macos")]
const PERMISSION_WAIT: Duration = Duration::from_secs(60);
const DEFAULT_SERVER: &str = "http://127.0.0.1:8787/";
const HOUSE_OUTSIDE_LINK: &str = "https://example.invalid/elsewhere";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Background, notifications, House, start at sign-in.
    Plain,
    /// The stand-in plays Cloudflare's browser check (STANDIN_APP_KEY).
    AppKey,
}

/// Runs the test, or refuses before anything starts when the machine is not marked disposable.
pub fn start(variant: Variant) {
    if std::env::var(GATE).as_deref() != Ok(GATE_VALUE) {
        eprintln!(
            "refusing to run: this test shows windows, posts system notifications and changes login items. Run it only on a disposable machine, with {GATE}={GATE_VALUE}"
        );
        std::process::exit(2);
    }
    let first = match single_instance::claim(None) {
        Ok(Instance::First(first)) => first,
        Ok(Instance::Second(_)) => {
            eprintln!("another AgentHub runs on this machine; the live test needs to be the only one");
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let application = gpui_platform::application();
    application.on_reopen(crate::app::open_main_window);
    application.run(move |cx| {
        crate::app::run(crate::app::Options::default(), Some(first), cx);
        run(variant, cx);
    });
}

fn run(variant: Variant, cx: &mut App) {
    cx.spawn(async |cx: &mut AsyncApp| {
        cx.background_executor().timer(LIMIT).await;
        eprintln!("agenthub --shell-live-test: not done after {LIMIT:?}");
        std::process::exit(1);
    })
    .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut test = match Test::new() {
            Ok(test) => test,
            Err(e) => {
                eprintln!("agenthub --shell-live-test: {e}");
                std::process::exit(1);
            }
        };
        test.keep_out_of_log("the password", test.password.clone());
        match variant {
            Variant::Plain => test.plain(cx).await,
            Variant::AppKey => test.app_key(cx).await,
        }
        test.log_holds_no_secrets();
        let failed = report(&test.checks, variant);
        if failed {
            std::process::exit(1);
        }
        // All passed: end through the app's own Quit, which the job checks ends the process.
        cx.update(|cx| super::on_tray_action(TrayAction::Quit, cx));
    })
    .detach();
}

/// One finding.
struct Check {
    name: &'static str,
    outcome: Result<(), String>,
}

/// Prints every check and adds it to the job summary. Returns whether one failed.
fn report(checks: &[Check], variant: Variant) -> bool {
    let lines: Vec<String> = checks
        .iter()
        .map(|check| match &check.outcome {
            Ok(()) => format!("PASS {}", check.name),
            Err(detail) => format!("FAIL {}: {detail}", check.name),
        })
        .collect();
    for line in &lines {
        println!("{line}");
    }
    if let Ok(summary) = std::env::var("GITHUB_STEP_SUMMARY") {
        let title = match variant {
            Variant::Plain => "The app around the conversations on the real desktop",
            Variant::AppKey => "The app behind Cloudflare's browser check",
        };
        let appended = std::fs::OpenOptions::new().append(true).create(true).open(summary).and_then(|mut file| {
            writeln!(file, "### {title}")?;
            lines.iter().try_for_each(|line| writeln!(file, "- {line}"))
        });
        if let Err(e) = appended {
            eprintln!("the job summary could not be written: {e}");
        }
    }
    checks.iter().any(|check| check.outcome.is_err())
}

struct Test {
    server: Url,
    username: String,
    password: String,
    pictures: PathBuf,
    checks: Vec<Check>,
    /// What must never reach the log file, by what it is: the password, keys, cookies, texts the test sent.
    secrets: Vec<(&'static str, String)>,
    /// The conversation the test's questions belong to (a question without one raises no alert: nothing to open).
    conversation: String,
}

impl Test {
    fn new() -> Result<Self, String> {
        let server = std::env::var("AGENTHUB_LIVE_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.to_owned());
        let pictures = std::env::var_os("AGENTHUB_LIVE_PICTURES")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("agenthub-shell-live-test"));
        Ok(Self {
            server: Url::parse(&server).map_err(|e| format!("AGENTHUB_LIVE_SERVER: {e}"))?,
            username: std::env::var("STANDIN_USERNAME").unwrap_or_else(|_| "person".into()),
            password: std::env::var("STANDIN_PASSWORD").unwrap_or_else(|_| "standin-password".into()),
            pictures,
            checks: Vec::new(),
            secrets: Vec::new(),
            conversation: String::new(),
        })
    }

    fn keep_out_of_log(&mut self, what: &'static str, value: String) {
        if !value.is_empty() {
            self.secrets.push((what, value));
        }
    }

    /// The app's log file, printed for the job log, holds none of the secrets and texts the test used.
    fn log_holds_no_secrets(&mut self) {
        match crate::logging::log_file() {
            Some(path) => {
                println!("----- the app's log file {} -----", path.display());
                match std::fs::read_to_string(path) {
                    Ok(text) => println!("{text}"),
                    Err(e) => println!("(cannot be read: {e})"),
                }
                println!("----- end of the log file -----");
            }
            None => println!("----- the app has no log file -----"),
        }
        let values: Vec<&str> = self.secrets.iter().map(|(_, value)| value.as_str()).collect();
        let outcome = match crate::logging::secrets_in_log_files(&values) {
            Ok(found) if found.is_empty() => Ok(()),
            Ok(found) => {
                let names: Vec<&str> =
                    self.secrets.iter().filter(|(_, value)| found.contains(&value.as_str())).map(|(what, _)| *what).collect();
                Err(format!("found {}", names.join(", ")))
            }
            Err(e) => Err(format!("the log files cannot be searched: {e}")),
        };
        self.check("the log file holds no password, key, cookie or message text", outcome);
    }

    fn check(&mut self, name: &'static str, outcome: Result<(), String>) {
        println!("{} {name}", if outcome.is_ok() { "pass" } else { "FAIL" });
        self.checks.push(Check { name, outcome });
    }

    async fn picture(&mut self, name: &str, cx: &mut AsyncApp) {
        cx.background_executor().timer(SETTLE).await;
        if let Err(e) = system::picture(&self.pictures, name) {
            eprintln!("picture {name}: {e}");
        }
    }

    // ------------------------------------------------------------------------------------------ the plain run

    async fn plain(&mut self, cx: &mut AsyncApp) {
        let signed_in = self.sign_in(None, cx).await;
        self.check("signs in to the stand-in", signed_in.clone().map(drop));
        let Ok(client) = signed_in else { return };
        let outcome = wait_until(cx, WAIT, |cx| app_windows(cx) == 1).await;
        self.check("the main window opens after signing in", outcome);
        self.background(cx).await;
        self.notifications(&client, cx).await;
        self.house(&client, cx).await;
        self.start_at_sign_in(cx).await;
    }

    async fn sign_in(&mut self, app_key: Option<String>, cx: &mut AsyncApp) -> Result<Client, String> {
        let attempt = SignInAttempt { server: self.server.clone(), username: self.username.clone(), password: self.password.clone(), app_key };
        cx.update(|cx| super::sign_in(attempt, cx)).await.map_err(|e| e.to_string())?;
        wait_until(cx, WAIT, |cx| matches!(Session::phase(cx), Phase::SignedIn { user: Some(_), .. })).await?;
        let client = cx.update(|cx| Session::client(cx)).ok_or("signed in without a client")?;
        for cookie in client.web_cookies() {
            self.keep_out_of_log("a login cookie", cookie.value);
        }
        Ok(client)
    }

    async fn background(&mut self, cx: &mut AsyncApp) {
        close_windows(cx);
        let gone = wait_until(cx, WAIT, |cx| app_windows(cx) == 0).await;
        self.check("closing the last window leaves the app running without windows", gone);
        let tray = cx.update(|cx| super::tray::is_shown(cx));
        self.check("the menu-bar / tray icon is there with the window closed", expect(tray, "the system reports no icon"));
        let online = wait_until(cx, WAIT, |cx| Session::connection(cx) == Some(ConnectionState::Online)).await;
        self.check("the live connection stays up with the window closed", online);
        self.picture("background-window-closed", cx).await;

        cx.update(|cx| super::on_tray_action(TrayAction::Open, cx));
        let reopened = wait_until(cx, WAIT, |cx| app_windows(cx) == 1).await;
        self.check("the tray's Open brings back one window", reopened);
        self.layout_check("after the tray's Open the window is laid out for its real size", cx).await;
        self.picture("background-open-from-tray", cx).await;

        close_windows(cx);
        let _ = wait_until(cx, WAIT, |cx| app_windows(cx) == 0).await;
        let second = cx.background_executor().spawn(async { system::start_again() }).await;
        let handed_over = match second {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("the second start ended with {status}")),
            Err(e) => Err(e),
        };
        self.check("a second start hands over and ends", handed_over);
        let one_window = wait_until(cx, WAIT, |cx| app_windows(cx) == 1).await;
        self.check("after a second start there is exactly one window", one_window);
        self.layout_check("after a second start the window is laid out for its real size", cx).await;
        #[cfg(target_os = "macos")]
        {
            let instances = system::running_instances().and_then(|n| expect(n == 1, &format!("{n} AgentHub processes run")));
            self.check("after a second start one AgentHub runs", instances);
        }
        self.picture("background-second-start", cx).await;
        close_windows(cx);
        let _ = wait_until(cx, WAIT, |cx| app_windows(cx) == 0).await;
    }

    /// Checks the app window once the system has settled it (the Dock switch and activation come a turn later).
    async fn layout_check(&mut self, name: &'static str, cx: &mut AsyncApp) {
        cx.background_executor().timer(SETTLE).await;
        let result = cx.update(|cx| {
            let window = cx.windows().into_iter().find(|w| is_app_window(*w)).ok_or("no app window")?;
            window.update(cx, |_, window, _| system::layout_matches_window(window)).map_err(|e| e.to_string())?
        });
        self.check(name, result);
    }

    // ------------------------------------------------------------------------------------------ notifications

    async fn notifications(&mut self, client: &Client, cx: &mut AsyncApp) {
        #[cfg(target_os = "macos")]
        {
            let granted = cx
                .background_executor()
                .spawn(async { notify::ask_permission(PERMISSION_WAIT) })
                .await
                .map_err(|e| e.to_string())
                .and_then(|granted| expect(granted, "the permission question was answered with no"));
            self.check("the system lets AgentHub show notifications (provisional permission: the real question is a hand check)", granted);
        }
        let (project, conversation) = match first_conversation(client).await {
            Ok(found) => found,
            Err(e) => return self.check("the stand-in has a conversation", Err(e)),
        };
        self.conversation = conversation.clone();

        let question = self.notify(serde_json::json!({"title": "Garden planner", "body": "Raised bed or pots?", "conversationId": conversation}));
        let arrived = match &question {
            Ok(id) => wait_delivered(id, cx).await,
            Err(e) => Err(e.clone()),
        };
        self.check("a question reaches the system with the window closed", arrived);
        self.picture("notification-question", cx).await;

        let house_news = self.notify(serde_json::json!({"kind": "house", "title": "House", "body": "A new version is ready"}));
        let arrived = match &house_news {
            Ok(id) => wait_delivered(id, cx).await,
            Err(e) => Err(e.clone()),
        };
        self.check("House news reaches the system", arrived);

        let answered = self.finished_answer(client, &project, cx).await;
        self.check("a finished answer reaches the system", answered);
        self.picture("notification-answer", cx).await;

        if let Ok(id) = &question {
            let before = shown_count(id);
            let reconnected = reconnect(client, cx).await;
            cx.background_executor().timer(QUIET).await;
            let after = shown_count(id);
            self.check(
                "a reconnect does not raise an alert twice",
                reconnected.and_then(|()| expect(after == before, &format!("shown {before} times before, {after} after"))),
            );
            let opened = open_delivered(id, cx).await;
            let shows = match opened {
                Ok(()) => wait_until(cx, WAIT, |cx| crate::app::shown_conversation(cx).as_deref() == Some(conversation.as_str())).await,
                Err(e) => Err(e),
            };
            self.check("opening the question shows its conversation", shows);
            let read = wait_status(client, id, NotificationStatus::Read, cx).await;
            self.check("opening the question marks it read", read);
            self.picture("notification-question-opened", cx).await;
            close_windows(cx);
        }
        if let Ok(id) = &house_news {
            let opened = open_delivered(id, cx).await;
            let shows = match opened {
                Ok(()) => wait_until(cx, WAIT, |cx| house::is_open(cx)).await,
                Err(e) => Err(e),
            };
            self.check("opening House news opens the House", shows);
            cx.update(house::close);
            close_windows(cx);
        }

        self.in_front(cx).await;
        self.read_elsewhere(client, cx).await;
    }

    /// Posts a question in the test's conversation; returns its id.
    fn question(&mut self, title: &str, body: &str) -> Result<String, String> {
        let conversation = self.conversation.clone();
        self.notify(serde_json::json!({"title": title, "body": body, "conversationId": conversation}))
    }

    /// Posts a notification through the stand-in's test route; returns its id.
    fn notify(&mut self, body: serde_json::Value) -> Result<String, String> {
        for field in ["title", "body"] {
            if let Some(text) = body.get(field).and_then(|v| v.as_str()) {
                self.keep_out_of_log("a notification's text", text.to_owned());
            }
        }
        let answer = system::request(&self.server, "POST", "/standin/notify", None, Some(&body.to_string()))?;
        if answer.status != 200 {
            return Err(format!("the stand-in answered {}: {}", answer.status, answer.body));
        }
        system::id_of(&answer.body).ok_or_else(|| "the stand-in's answer has no id".into())
    }

    /// Sends a message in a new conversation of `project` (a reply in the question's own conversation would answer
    /// the question) and waits for its finished answer to reach the system.
    async fn finished_answer(&mut self, client: &Client, project: &str, cx: &mut AsyncApp) -> Result<(), String> {
        let other = client.create_conversation(project, Some("Live test")).await.map_err(|e| e.to_string())?;
        let account = client.accounts().await.map_err(|e| e.to_string())?.into_iter().next().ok_or("the stand-in has no account")?;
        let choice = AccountChoice { account: account.id, model: None, effort: None };
        let prompt = "chunks=3 delay=50 about the live test's garden";
        self.keep_out_of_log("a message's text", prompt.to_owned());
        let turn = client.send(&other.id, prompt, &[choice], &[]).await.map_err(|e| e.to_string())?;
        wait_delivered(&turn.id, cx).await
    }

    async fn in_front(&mut self, cx: &mut AsyncApp) {
        cx.update(crate::app::open_main_window);
        let front = wait_until(cx, WAIT, |cx| cx.active_window().is_some()).await;
        let outcome = match front {
            Ok(()) => match self.question("While in front", "Seen in the app") {
                Ok(id) => {
                    cx.background_executor().timer(QUIET).await;
                    expect(shown_count(&id) == 0, "an alert was raised although AgentHub was in front")
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(format!("no AgentHub window came to the front: {e}")),
        };
        self.check("no alert while an AgentHub window is in front", outcome);
        close_windows(cx);
        let _ = wait_until(cx, WAIT, |cx| app_windows(cx) == 0).await;
    }

    async fn read_elsewhere(&mut self, client: &Client, cx: &mut AsyncApp) {
        let other = match self.other_device().await {
            Ok(other) => other,
            Err(e) => return self.check("a second device signs in", Err(e)),
        };
        // Read elsewhere after the alert: the server tells the person's devices (`notification.status`) and the alert
        // goes at once. (A server without that frame gets the same at the next catch-up, core's other path.)
        let withdrawn = match self.question("Read elsewhere", "Answered on the phone") {
            Ok(id) => match wait_delivered(&id, cx).await {
                Ok(()) => match other.read_notification(&id).await {
                    Ok(()) => wait_outside(cx, WAIT, || !is_delivered(&id)).await,
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        self.check("an alert read on another device is withdrawn at once", withdrawn);
        let caught_up = self.withdrawn_at_catch_up(client, &other, cx).await;
        self.check("with a server that sends no status frame, it is withdrawn at the next catch-up", caught_up);
        // Read elsewhere before the app heard of it: no alert at all. The app is off the live connection first (and
        // past the look it takes at notifications when the connection drops), so it can only learn of it at the catch-up.
        client.set_device_connection(false);
        let offline = wait_until(cx, WAIT, |cx| Session::connection(cx) != Some(ConnectionState::Online)).await;
        cx.background_executor().timer(QUIET).await;
        let quiet = match offline.and_then(|()| self.question("Already read", "Read on the phone first")) {
            Ok(id) => match other.read_notification(&id).await {
                Ok(()) => {
                    let reconnected = reconnect(client, cx).await;
                    cx.background_executor().timer(QUIET).await;
                    reconnected.and(expect(shown_count(&id) == 0, "an alert was raised for a notification already read"))
                }
                Err(e) => Err(e.to_string()),
            },
            Err(e) => Err(e),
        };
        self.check("no alert for a notification already read on another device", quiet);
    }

    /// The stand-in plays a server from before `notification.status`: the alert stays until the app catches up.
    async fn withdrawn_at_catch_up(&mut self, client: &Client, other: &Client, cx: &mut AsyncApp) -> Result<(), String> {
        self.status_frames(false)?;
        let outcome = async {
            let id = self.question("Read elsewhere, older server", "Answered on the phone")?;
            wait_delivered(&id, cx).await?;
            other.read_notification(&id).await.map_err(|e| e.to_string())?;
            cx.background_executor().timer(QUIET).await;
            expect(is_delivered(&id), "withdrawn without a status frame, so the test does not play an older server")?;
            reconnect(client, cx).await?;
            wait_outside(cx, WAIT, || !is_delivered(&id)).await
        }
        .await;
        self.status_frames(true)?;
        outcome
    }

    fn status_frames(&self, on: bool) -> Result<(), String> {
        let answer = system::request(&self.server, "POST", "/standin/status-frames", None, Some(&serde_json::json!({ "on": on }).to_string()))?;
        expect(answer.status == 200, &format!("the stand-in answered {}", answer.status))
    }

    /// A second client, as the person's phone would be, with its own data folder.
    async fn other_device(&self) -> Result<Client, String> {
        let dir = std::env::temp_dir().join(format!("agenthub-live-test-other-{}", std::process::id()));
        let device = session::device_info(&super::preferences::DevicePreferences {
            id: "live-test-other-device".into(),
            name: "Other device".into(),
            allow_control: false,
            allow_agents: false,
        });
        let mut config = ClientConfig::new(self.server.clone(), dir.join("client"), device);
        config.secrets = Some(Arc::new(FileSecretStore::new(dir.join("secrets"))) as Arc<dyn SecretStore>);
        if let Ok(key) = std::env::var("STANDIN_APP_KEY") {
            let client = Client::new(config.clone(), |_| {}).map_err(|e| e.to_string())?;
            client.set_app_key(Some(&key)).await.map_err(|e| e.to_string())?;
        }
        let client = Client::new(config, |_| {}).map_err(|e| e.to_string())?;
        client.login(&self.username, &self.password).await.map_err(|e| e.to_string())?;
        Ok(client)
    }

    // ------------------------------------------------------------------------------------------ the House

    async fn house(&mut self, client: &Client, cx: &mut AsyncApp) {
        let caught = cx.update(webview::catch_browser_requests);
        let watch = UiWatch::start(cx);
        let started = Instant::now();
        cx.update(house::open);
        let window = wait_for_house(cx).await;
        let signed_in = match &window {
            Ok(window) => wait_for_text(*window, "Signed in.", cx).await,
            Err(e) => Err(e.clone()),
        };
        let opened_in = started.elapsed();
        let longest_stall = watch.stop();
        println!("the House showed its page after {opened_in:?}; the app's longest stall meanwhile: {longest_stall:?}");
        self.check("the House opens in its own window, signed in", signed_in);
        self.check(
            "the app stays responsive while the House opens (no stall over 0.5 s)",
            expect(longest_stall <= MAX_STALL, &format!("it stalled for {longest_stall:?} (the House took {opened_in:?})")),
        );
        self.picture("house-signed-in", cx).await;

        let outside = match &window {
            Ok(window) => {
                let clicked = run_script(*window, "document.getElementById('outside').click(); true", cx).await;
                clicked.and(
                    wait_until(cx, WAIT, |_| {
                        caught.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|url| url.as_str() == HOUSE_OUTSIDE_LINK)
                    })
                    .await,
                )
            }
            Err(e) => Err(e.clone()),
        };
        self.check("a link away from the server goes to the browser (caught, nothing opened)", outside);

        cx.update(session::sign_out).await;
        let closed = wait_until(cx, WAIT, |cx| !house::is_open(cx)).await;
        self.check("signing out closes the House window (its private web storage goes with it)", closed);
        cx.update(house::open);
        cx.background_executor().timer(QUIET).await;
        let not_offered = expect(!cx.update(|cx| house::is_open(cx)), "the House opened while signed out");
        self.check("the House does not open while signed out", not_offered);
        let forgotten = expect(
            !client.web_cookies().iter().any(|c| c.name == "ah_session"),
            "the client still holds the login cookie it would give a House window",
        );
        self.check("after signing out the app holds no login for a House window", forgotten);
        let again = self.sign_in(None, cx).await.map(drop);
        self.check("signs in again", again);
        close_windows(cx);
    }

    // ------------------------------------------------------------------------------------------ start at sign-in

    async fn start_at_sign_in(&mut self, cx: &mut AsyncApp) {
        let on = autostart::set_enabled(true).and_then(|()| autostart::is_enabled()).map_err(|e| e.to_string());
        self.check("switching start at sign-in on registers AgentHub with the system", on.and_then(|on| expect(on, "the system does not list it")));
        cx.update(crate::app::open_main_window);
        self.picture("start-at-sign-in-on", cx).await;
        let off = autostart::set_enabled(false).and_then(|()| autostart::is_enabled()).map_err(|e| e.to_string());
        self.check("switching it off removes it again", off.and_then(|on| expect(!on, "the system still lists it")));
        close_windows(cx);
    }

    // ------------------------------------------------------------------------------------------ the app-key run

    async fn app_key(&mut self, cx: &mut AsyncApp) {
        let key = std::env::var("STANDIN_APP_KEY").ok();
        if let Some(key) = &key {
            self.keep_out_of_log("the app key", key.clone());
        }
        let refused = cx
            .update(|cx| {
                let attempt =
                    SignInAttempt { server: self.server.clone(), username: self.username.clone(), password: self.password.clone(), app_key: None };
                super::sign_in(attempt, cx)
            })
            .await;
        self.check(
            "without the app key, signing in meets Cloudflare's browser check (not a wrong password)",
            match refused {
                Err(super::login::LoginError::CloudflareChallenge { app_key_sent: false }) => Ok(()),
                other => Err(format!("{other:?}")),
            },
        );
        let signed_in = self.sign_in(key, cx).await;
        self.check("with the app key, signing in works", signed_in.map(drop));
        let offered = wait_until(cx, WAIT, |cx| house::is_offered(cx)).await;
        self.check("the server's House is offered", offered);
        cx.update(house::open);
        let window = wait_for_house(cx).await;
        let explained = match window {
            Ok(window) => {
                // The web view cannot send the app key, so the stand-in's check page stays; the window explains it.
                wait_until(cx, Duration::from_secs(25), |cx| {
                    window.read_with(cx, |house, _| house.explains_challenge()).unwrap_or(false)
                })
                .await
            }
            Err(e) => Err(e),
        };
        self.check("the House window explains Cloudflare's check it cannot pass", explained);
        self.picture("house-cloudflare-check", cx).await;
        cx.update(house::close);
    }
}

fn expect(condition: bool, otherwise: &str) -> Result<(), String> {
    if condition { Ok(()) } else { Err(otherwise.to_owned()) }
}

/// Waits until `done` holds, looking every [`POLL`].
async fn wait_until(cx: &mut AsyncApp, limit: Duration, mut done: impl FnMut(&mut App) -> bool) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if cx.update(&mut done) {
            return Ok(());
        }
        if started.elapsed() > limit {
            return Err(format!("not within {limit:?}"));
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// The windows a person sees and can close: the main window and Settings-like ones (gpui-component's Root), and the
/// House. Not the devices part's overlay windows, which are hidden until needed.
fn is_app_window(window: gpui::AnyWindowHandle) -> bool {
    window.downcast::<gpui_component::Root>().is_some() || window.downcast::<WebWindow>().is_some()
}

fn app_windows(cx: &App) -> usize {
    cx.windows().into_iter().filter(|w| is_app_window(*w)).count()
}

/// The longest the app's UI thread may be busy while a window opens.
const MAX_STALL: Duration = Duration::from_millis(500);
/// How often [`UiWatch`] looks.
const TICK: Duration = Duration::from_millis(50);

/// Measures the longest gap between ticks of a task on the UI thread: how long the app could not react.
struct UiWatch {
    running: std::rc::Rc<std::cell::Cell<bool>>,
    longest: std::rc::Rc<std::cell::Cell<Duration>>,
}

impl UiWatch {
    fn start(cx: &mut AsyncApp) -> Self {
        let running = std::rc::Rc::new(std::cell::Cell::new(true));
        let longest = std::rc::Rc::new(std::cell::Cell::new(Duration::ZERO));
        let (still, worst) = (running.clone(), longest.clone());
        cx.spawn(async move |cx: &mut AsyncApp| {
            let mut last = Instant::now();
            while still.get() {
                cx.background_executor().timer(TICK).await;
                let gap = last.elapsed().saturating_sub(TICK);
                worst.set(worst.get().max(gap));
                last = Instant::now();
            }
        })
        .detach();
        Self { running, longest }
    }

    fn stop(self) -> Duration {
        self.running.set(false);
        self.longest.get()
    }
}

/// Waits until `done` holds, asking it without holding the app: for questions to the system that may run the
/// window's message loop (COM on Windows), which must not happen while gpui holds the app.
async fn wait_outside(cx: &mut AsyncApp, limit: Duration, mut done: impl FnMut() -> bool) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if done() {
            return Ok(());
        }
        if started.elapsed() > limit {
            return Err(format!("not within {limit:?}"));
        }
        cx.background_executor().timer(POLL).await;
    }
}

fn close_windows(cx: &mut AsyncApp) {
    cx.update(|cx| {
        for window in cx.windows().into_iter().filter(|w| is_app_window(*w)) {
            window.update(cx, |_, window, _| window.remove_window()).ok();
        }
    });
}

/// The project and id of a conversation of the stand-in's.
async fn first_conversation(client: &Client) -> Result<(String, String), String> {
    for project in client.projects().await.map_err(|e| e.to_string())? {
        if let Some(conversation) = client.conversations(&project.id).await.map_err(|e| e.to_string())?.into_iter().next() {
            return Ok((project.id, conversation.id));
        }
    }
    Err("the stand-in has no conversation".into())
}

fn is_delivered(id: &str) -> bool {
    notify::delivered(WAIT).is_ok_and(|all| all.iter().any(|(delivered, _)| delivered == id))
}

async fn wait_delivered(id: &str, cx: &mut AsyncApp) -> Result<(), String> {
    wait_outside(cx, WAIT, || is_delivered(id)).await.map_err(|e| {
        let handed = shown_count(id) > 0;
        let decisions = notifications::decisions_for(id);
        let held = notify::delivered(WAIT).map(|all| all.len());
        let front = cx.update(|cx| notifications::app_in_front(cx));
        format!(
            "not delivered to the system: {e} (the app decided {decisions:?}; handed to the system: {handed}; it holds {held:?} alerts; AgentHub in front: {front})"
        )
    })
}

fn shown_count(id: &str) -> usize {
    notify::shown_ids().iter().filter(|shown| shown.as_str() == id).count()
}

/// What the system holds for alert `id`, handed to the same code a click on it runs.
async fn open_delivered(id: &str, cx: &mut AsyncApp) -> Result<(), String> {
    let delivered = notify::delivered(WAIT).map_err(|e| e.to_string())?;
    let target: Target = delivered
        .into_iter()
        .find(|(delivered, _)| delivered == id)
        .and_then(|(_, target)| target)
        .ok_or("the delivered alert carries no target")?;
    cx.update(|cx| notifications::open(target, cx));
    Ok(())
}

async fn wait_status(client: &Client, id: &str, status: NotificationStatus, cx: &mut AsyncApp) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let list = client.notifications(NotificationFilter::All).await.map_err(|e| e.to_string())?;
        if list.items.iter().any(|n| n.id == id && n.status == status) {
            return Ok(());
        }
        if started.elapsed() > WAIT {
            return Err(format!("the server does not have it as {status:?}"));
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// Ends the live connection and opens it again, which makes the client catch up on notifications.
async fn reconnect(client: &Client, cx: &mut AsyncApp) -> Result<(), String> {
    client.set_device_connection(false);
    wait_until(cx, WAIT, |cx| Session::connection(cx) != Some(ConnectionState::Online)).await?;
    client.set_device_connection(true);
    wait_until(cx, WAIT, |cx| Session::connection(cx) == Some(ConnectionState::Online)).await
}

async fn wait_for_house(cx: &mut AsyncApp) -> Result<WindowHandle<WebWindow>, String> {
    let started = Instant::now();
    loop {
        if let Some(window) = cx.update(|cx| cx.windows().into_iter().find_map(|w| w.downcast::<WebWindow>())) {
            return Ok(window);
        }
        if started.elapsed() > WAIT {
            return Err("no House window".into());
        }
        cx.background_executor().timer(POLL).await;
    }
}

async fn run_script(window: WindowHandle<WebWindow>, script: &str, cx: &mut AsyncApp) -> Result<String, String> {
    let (sender, receiver) = async_channel::bounded(1);
    window.update(cx, |house, _, _| house.run_script(script, sender)).map_err(|e| e.to_string())??;
    receiver.recv().await.map_err(|e| e.to_string())
}

async fn wait_for_text(window: WindowHandle<WebWindow>, text: &str, cx: &mut AsyncApp) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let shown = run_script(window, "document.body ? document.body.innerText : ''", cx).await.unwrap_or_default();
        if shown.contains(text) {
            return Ok(());
        }
        if started.elapsed() > WAIT {
            return Err(format!("the page shows {shown:?}"));
        }
        cx.background_executor().timer(POLL).await;
    }
}
