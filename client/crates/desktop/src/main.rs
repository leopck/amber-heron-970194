//! AgentHub for Mac and Windows.
mod bench;
mod chat;
mod images;
mod metrics;
mod pictures;
mod theme;

use std::{path::PathBuf, process::ExitCode};

use pictures::Pictures;

/// What the command line asked for.
#[derive(Debug)]
enum Command {
    BenchScroll(bench::Options),
}

#[derive(Debug, thiserror::Error, PartialEq)]
enum ArgsError {
    #[error("unknown argument {0:?}")]
    Unknown(String),
    #[error("{0} needs a number")]
    NotANumber(&'static str),
    #[error("{0} needs a value")]
    Missing(&'static str),
}

fn number(value: Option<String>, flag: &'static str) -> Result<usize, ArgsError> {
    value.and_then(|v| v.parse().ok()).ok_or(ArgsError::NotANumber(flag))
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, ArgsError> {
    let mut options = bench::Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bench-scroll" => {}
            "--turns" => options.turns = number(args.next(), "--turns")?,
            "--frames" => options.frames_per_phase = number(args.next(), "--frames")?,
            "--pictures" => {
                options.pictures = Pictures::into_dir(PathBuf::from(args.next().ok_or(ArgsError::Missing("--pictures"))?))
            }
            other => return Err(ArgsError::Unknown(other.to_owned())),
        }
    }
    Ok(Command::BenchScroll(options))
}

fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("agenthub: {e}");
            return ExitCode::from(2);
        }
    };
    match command {
        Command::BenchScroll(options) => gpui_platform::application().run(move |cx| bench::run(options, cx)),
    }
    ExitCode::SUCCESS
}
