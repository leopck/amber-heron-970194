//! AgentHub for Mac and Windows.
mod app;
mod bench;
mod chat;
mod devices;
mod downloads;
mod images;
mod logging;
mod metrics;
mod pictures;
mod shell;
mod theme;

use std::{path::PathBuf, process::ExitCode, time::Duration};

use pictures::Pictures;
use url::Url;

/// Environment variable with the password for `--sign-in`, so it does not show in the process list.
const PASSWORD_VARIABLE: &str = "AGENTHUB_PASSWORD";

/// What the command line asked for.
#[derive(Debug)]
enum Command {
    App(Box<app::Options>),
    BenchScroll(bench::Options),
    BenchRemoteScreen { frames: usize },
    DevicePictures(PathBuf),
    #[cfg(feature = "window-pictures")]
    ShellPictures(PathBuf),
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    Tour(app::tour::TourOptions),
    #[cfg(debug_assertions)]
    OverlayLiveTest,
    #[cfg(debug_assertions)]
    ShellLiveTest(shell::live_test::Variant),
}

#[derive(Debug, thiserror::Error, PartialEq)]
enum ArgsError {
    #[error("unknown argument {0:?}")]
    Unknown(String),
    #[error("{0} needs a number")]
    NotANumber(&'static str),
    #[error("{0} needs a value")]
    Missing(&'static str),
    #[error("{0} is not a valid server address")]
    #[cfg_attr(not(debug_assertions), expect(dead_code, reason = "only debug builds take server addresses"))]
    BadServer(String),
    #[error("--sign-in needs the password in the environment variable {PASSWORD_VARIABLE}")]
    #[cfg_attr(not(debug_assertions), expect(dead_code, reason = "only debug builds sign in at start"))]
    NoPassword,
}

fn number(value: Option<String>, flag: &'static str) -> Result<usize, ArgsError> {
    value.and_then(|v| v.parse().ok()).ok_or(ArgsError::NotANumber(flag))
}

fn path(value: Option<String>, flag: &'static str) -> Result<PathBuf, ArgsError> {
    value.map(PathBuf::from).ok_or(ArgsError::Missing(flag))
}

#[cfg_attr(not(debug_assertions), expect(dead_code, reason = "only debug builds take server addresses on the command line"))]
fn address(value: Option<String>, flag: &'static str) -> Result<Url, ArgsError> {
    let value = value.ok_or(ArgsError::Missing(flag))?;
    Url::parse(&value).map_err(|_| ArgsError::BadServer(value))
}

/// `--tour`, `--tour-on-screen`, `--tour-theme`, `--tour-scenario`.
#[cfg(all(debug_assertions, feature = "window-pictures"))]
struct TourArgs {
    pictures: Option<app::tour::Pictures>,
    mode: theme::Mode,
    scenario: app::tour::Scenario,
}

#[cfg(all(debug_assertions, feature = "window-pictures"))]
impl Default for TourArgs {
    fn default() -> Self {
        Self { pictures: None, mode: theme::Mode::Light, scenario: app::tour::Scenario::Repository }
    }
}

/// Everything the command line says, before deciding what to run.
#[derive(Default)]
struct Parsed {
    app: app::Options,
    bench: bench::Options,
    bench_scroll: bool,
    bench_remote_screen: bool,
    device_pictures: Option<PathBuf>,
    #[cfg(feature = "window-pictures")]
    shell_pictures: Option<PathBuf>,
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    tour: TourArgs,
    #[cfg(debug_assertions)]
    overlay_live_test: bool,
    #[cfg(debug_assertions)]
    shell_live_test: Option<shell::live_test::Variant>,
}

fn parse_args(
    args: impl IntoIterator<Item = String>,
    #[cfg_attr(not(debug_assertions), expect(unused_variables, reason = "only debug builds sign in at start"))] password: Option<String>,
) -> Result<Command, ArgsError> {
    let mut parsed = Parsed::default();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bench-scroll" => parsed.bench_scroll = true,
            "--turns" => parsed.bench.turns = number(args.next(), "--turns")?,
            "--frames" => parsed.bench.frames_per_phase = number(args.next(), "--frames")?,
            "--pictures" => parsed.bench.pictures = Pictures::into_dir(path(args.next(), "--pictures")?),
            "--unbounded-shaping" => parsed.bench.unbounded_shaping = true,
            "--bench-remote-screen" => parsed.bench_remote_screen = true,
            "--device-pictures" => parsed.device_pictures = Some(path(args.next(), "--device-pictures")?),
            #[cfg(feature = "window-pictures")]
            "--shell-pictures" => parsed.shell_pictures = Some(path(args.next(), "--shell-pictures")?),
            "--data-dir" => parsed.app.data_dir = Some(path(args.next(), "--data-dir")?),
            "--background" => parsed.app.background = true,
            "--close-windows-after" => {
                let seconds = number(args.next(), "--close-windows-after")?;
                parsed.app.close_windows_after = Some(Duration::from_secs(seconds as u64));
            }
            #[cfg(debug_assertions)]
            "--sign-in" => {
                let server = address(args.next(), "--sign-in")?;
                let username = args.next().ok_or(ArgsError::Missing("--sign-in"))?;
                let password = password.clone().ok_or(ArgsError::NoPassword)?;
                parsed.app.sign_in = Some(app::SignIn { server, username, password });
            }
            #[cfg(debug_assertions)]
            "--access-login" => {
                let server = address(args.next(), "--access-login")?;
                let login = address(args.next(), "--access-login")?;
                parsed.app.access_login = Some((server, login));
            }
            #[cfg(debug_assertions)]
            "--overlay-live-test" => parsed.overlay_live_test = true,
            #[cfg(debug_assertions)]
            "--shell-live-test" => {
                let variant = match args.next_if(|word| word == "app-key") {
                    Some(_) => shell::live_test::Variant::AppKey,
                    None => shell::live_test::Variant::Plain,
                };
                parsed.shell_live_test = Some(variant);
            }
            #[cfg(all(debug_assertions, feature = "window-pictures"))]
            "--tour" => parsed.tour.pictures = Some(app::tour::Pictures::Offscreen(path(args.next(), "--tour")?)),
            #[cfg(all(debug_assertions, feature = "window-pictures"))]
            "--tour-on-screen" => parsed.tour.pictures = Some(app::tour::Pictures::OnScreen(path(args.next(), "--tour-on-screen")?)),
            #[cfg(all(debug_assertions, feature = "window-pictures"))]
            "--tour-theme" => {
                parsed.tour.mode = match args.next().as_deref() {
                    Some("light") => theme::Mode::Light,
                    Some("dark") => theme::Mode::Dark,
                    _ => return Err(ArgsError::Missing("--tour-theme light|dark")),
                }
            }
            #[cfg(all(debug_assertions, feature = "window-pictures"))]
            "--tour-scenario" => {
                parsed.tour.scenario = match args.next().as_deref() {
                    Some("repository") => app::tour::Scenario::Repository,
                    Some("standin") => app::tour::Scenario::Standin,
                    Some("standin-app-key") => app::tour::Scenario::StandinAppKey,
                    _ => return Err(ArgsError::Missing("--tour-scenario repository|standin|standin-app-key")),
                }
            }
            other => return Err(ArgsError::Unknown(other.to_owned())),
        }
    }
    command(parsed)
}

/// The offscreen tour is a command of its own; the on-screen tour runs inside the app, so it goes into its options.
#[cfg(all(debug_assertions, feature = "window-pictures"))]
fn take_tour(mut parsed: Parsed) -> Result<Result<Command, Parsed>, ArgsError> {
    let Some(pictures) = parsed.tour.pictures.take() else { return Ok(Err(parsed)) };
    let data_dir = parsed.app.data_dir.clone().ok_or(ArgsError::Missing("--tour needs --data-dir"))?;
    // The tour signs in itself, as each scenario needs.
    let sign_in = parsed.app.sign_in.take().ok_or(ArgsError::Missing("--tour needs --sign-in"))?;
    let TourArgs { mode, scenario, .. } = parsed.tour;
    let options = app::tour::TourOptions { pictures: pictures.clone(), mode, scenario, data_dir, sign_in };
    match pictures {
        app::tour::Pictures::Offscreen(_) => Ok(Ok(Command::Tour(options))),
        app::tour::Pictures::OnScreen(_) => {
            parsed.app.tour = Some(options);
            Ok(Err(parsed))
        }
    }
}

fn command(parsed: Parsed) -> Result<Command, ArgsError> {
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    let parsed = match take_tour(parsed)? {
        Ok(command) => return Ok(command),
        Err(parsed) => parsed,
    };
    #[cfg(debug_assertions)]
    if parsed.overlay_live_test {
        return Ok(Command::OverlayLiveTest);
    }
    #[cfg(debug_assertions)]
    if let Some(variant) = parsed.shell_live_test {
        return Ok(Command::ShellLiveTest(variant));
    }
    Ok(match parsed {
        #[cfg(feature = "window-pictures")]
        Parsed { shell_pictures: Some(dir), .. } => Command::ShellPictures(dir),
        Parsed { device_pictures: Some(dir), .. } => Command::DevicePictures(dir),
        Parsed { bench_remote_screen: true, bench, .. } => Command::BenchRemoteScreen { frames: bench.frames_per_phase },
        Parsed { bench_scroll: true, bench, .. } => Command::BenchScroll(bench),
        Parsed { app, .. } => Command::App(Box::new(app)),
    })
}

/// The password for `--sign-in`; release builds have neither and never read the variable.
fn start_password() -> Option<String> {
    if cfg!(debug_assertions) { std::env::var(PASSWORD_VARIABLE).ok() } else { None }
}

impl Command {
    /// `--data-dir`, for the commands that keep data.
    fn data_dir(&self) -> Option<&std::path::Path> {
        match self {
            Command::App(options) => options.data_dir.as_deref(),
            #[cfg(all(debug_assertions, feature = "window-pictures"))]
            Command::Tour(options) => Some(&options.data_dir),
            _ => None,
        }
    }
}

/// One AgentHub per person and data folder. `Err` is the exit code of a second start, which hands over to the
/// first and ends; when the check itself fails, the app starts anyway.
fn claim_instance(data_dir: Option<&std::path::Path>) -> Result<Option<shell::single_instance::First>, ExitCode> {
    match shell::single_instance::claim(data_dir) {
        Ok(shell::single_instance::Instance::First(first)) => Ok(Some(first)),
        Ok(shell::single_instance::Instance::Second(second)) => match second.hand_over() {
            Ok(()) => Err(ExitCode::SUCCESS),
            Err(e) => {
                eprintln!("agenthub: {e}");
                Err(ExitCode::from(1))
            }
        },
        Err(e) => {
            log::error!("{e}");
            Ok(None)
        }
    }
}

fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1), start_password()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("agenthub: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = logging::folder(command.data_dir()).and_then(|folder| logging::install(&folder)) {
        eprintln!("agenthub: no log file: {e}");
    }
    match command {
        Command::App(options) => {
            let instance = match claim_instance(options.data_dir.as_deref()) {
                Ok(instance) => instance,
                Err(code) => return code,
            };
            let application = gpui_platform::application();
            application.on_reopen(app::open_main_window);
            application.run(move |cx| app::run(*options, instance, cx));
        }
        Command::BenchScroll(options) => gpui_platform::application().run(move |cx| bench::run(options, cx)),
        Command::BenchRemoteScreen { frames } => gpui_platform::application().run(move |cx| devices::bench::run(frames, cx)),
        Command::DevicePictures(dir) => gpui_platform::application().run(move |cx| devices::pictures::run(dir, cx)),
        #[cfg(debug_assertions)]
        Command::OverlayLiveTest => devices::live_test::start(),
        #[cfg(debug_assertions)]
        Command::ShellLiveTest(variant) => shell::live_test::start(variant),
        #[cfg(feature = "window-pictures")]
        Command::ShellPictures(dir) => {
            if let Err(e) = shell::pictures::run(&dir) {
                eprintln!("agenthub --shell-pictures: {e}");
                return ExitCode::from(2);
            }
        }
        #[cfg(all(debug_assertions, feature = "window-pictures"))]
        Command::Tour(options) => app::tour::finish(app::tour::run_offscreen(options)),
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, ArgsError> {
        parse_args(args.iter().map(|a| a.to_string()), Some("secret".into()))
    }

    #[test]
    fn no_arguments_start_the_app() {
        assert!(matches!(parse(&[]), Ok(Command::App(o)) if o.data_dir.is_none() && !o.background));
    }

    #[test]
    fn app_options_are_read() {
        let Ok(Command::App(options)) = parse(&["--data-dir", "/tmp/x", "--background", "--close-windows-after", "5"]) else {
            panic!("app")
        };
        assert_eq!(options.data_dir, Some(PathBuf::from("/tmp/x")));
        assert!(options.background);
        assert_eq!(options.close_windows_after, Some(Duration::from_secs(5)));
    }

    #[test]
    fn the_bench_takes_its_numbers() {
        let Ok(Command::BenchScroll(options)) = parse(&["--bench-scroll", "--turns", "50", "--frames", "10"]) else { panic!("bench") };
        assert_eq!((options.turns, options.frames_per_phase), (50, 10));
    }

    #[test]
    fn bad_arguments_are_refused() {
        assert_eq!(parse(&["--turns", "many"]).err(), Some(ArgsError::NotANumber("--turns")));
        assert_eq!(parse(&["--wat"]).err(), Some(ArgsError::Unknown("--wat".into())));
        assert_eq!(parse(&["--data-dir"]).err(), Some(ArgsError::Missing("--data-dir")));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn signing_in_at_start_needs_a_password() {
        let Ok(Command::App(options)) = parse(&["--sign-in", "http://127.0.0.1:9", "admin"]) else { panic!("app") };
        assert_eq!(options.sign_in.map(|s| s.password), Some("secret".to_owned()));
        let without = parse_args(["--sign-in", "http://127.0.0.1:9", "admin"].map(String::from), None);
        assert_eq!(without.err(), Some(ArgsError::NoPassword));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_shell_live_test_takes_an_optional_app_key_word() {
        use shell::live_test::Variant;
        assert!(matches!(parse(&["--shell-live-test"]), Ok(Command::ShellLiveTest(Variant::Plain))));
        assert!(matches!(parse(&["--shell-live-test", "app-key"]), Ok(Command::ShellLiveTest(Variant::AppKey))));
        assert!(
            matches!(parse(&["--shell-live-test", "--data-dir", "/tmp/x"]), Ok(Command::ShellLiveTest(Variant::Plain))),
            "a following flag is not taken for the variant"
        );
    }
}
