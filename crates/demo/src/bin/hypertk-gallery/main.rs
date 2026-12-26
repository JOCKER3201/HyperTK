//! HyperTK, no upstream counterpart: the gallery, the batch-2 toolkit in
//! one layer window.
//!
//! Usage: `hypertk-gallery [--output NAME] [--seed IMAGE] [--seconds N]
//! [--shm] [--no-accessibility]`, `hypertk-gallery --lock [--output NAME]
//! [--unlock-after N]` for the session lock, or `hypertk-gallery --services
//! [--output NAME] [--inhibit-idle]` for the services window; `--version`,
//! `--help`.
//!
//! The gallery (`gallery.rs` documents the layout): the installed
//! applications (`hypertk-svc-desktop`) in a `ListView` with their theme
//! icons (`hypertk-image`), a `TextInput`, a colour scheme generated from
//! an image's pixels (`hypertk-color`; the built-in seed or `--seed`), a
//! workspace indicator following Hyprland (`hypertk-svc-hyprland`), a
//! `PopupWindow` opened by a button, a spring and a tween Behavior, and the
//! accessibility tree (unless `--no-accessibility`). What happens is logged
//! at `info` (`HYPERTK_LOG=hypertk_gallery=debug` adds every frame and
//! scroll position); the end-to-end tests read that log and screenshots.
//!
//! `--services` shows the batch-3 services instead (`services.rs` documents
//! the layout): the toplevels with a live thumbnail of the newest, the
//! notification server, the tray, the media player, the battery, idle
//! inhibition, the clipboard and the backlights.
//!
//! `--lock` locks the session (`ext-session-lock-v1`) with a lock window
//! on every screen, each holding a text field: typing `unlock` and Return
//! unlocks, as does `--unlock-after N` seconds; the program then quits.

mod gallery;
mod lock;
mod services;
mod theme;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hypertk::core::Timer;
use hypertk::{App, AppOptions};

use crate::theme::Palette;

const USAGE: &str = "\
usage: hypertk-gallery [--output NAME] [--seed IMAGE] [--seconds N] [--shm]
                       [--no-accessibility]
       hypertk-gallery --lock [--output NAME] [--unlock-after N] [--seconds N]
       hypertk-gallery --services [--output NAME] [--inhibit-idle] [--seconds N]
       hypertk-gallery --version | --help
";

/// The parsed command line.
#[derive(Debug, Default, PartialEq)]
struct Options {
    output: Option<String>,
    seed: Option<PathBuf>,
    seconds: Option<f64>,
    shm: bool,
    no_accessibility: bool,
    lock: bool,
    unlock_after: Option<f64>,
    services: bool,
    inhibit_idle: bool,
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run(Options),
    Version,
    Help,
}

fn seconds(name: &str, text: &str) -> Result<f64, String> {
    text.parse()
        .ok()
        .filter(|s: &f64| s.is_finite() && *s >= 0.0)
        .ok_or_else(|| format!("{name}: not a number of seconds: {text}"))
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut options = Options::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = |name: &str| {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            "--shm" => options.shm = true,
            "--no-accessibility" => options.no_accessibility = true,
            "--lock" => options.lock = true,
            "--services" => options.services = true,
            "--inhibit-idle" => options.inhibit_idle = true,
            "--output" => options.output = Some(value("--output")?),
            "--seed" => options.seed = Some(PathBuf::from(value("--seed")?)),
            "--seconds" => options.seconds = Some(seconds("--seconds", &value("--seconds")?)?),
            "--unlock-after" => {
                options.unlock_after = Some(seconds("--unlock-after", &value("--unlock-after")?)?)
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if options.unlock_after.is_some() && !options.lock {
        return Err("--unlock-after needs --lock".into());
    }
    if options.inhibit_idle && !options.services {
        return Err("--inhibit-idle needs --services".into());
    }
    if options.lock && options.services {
        return Err("--lock and --services exclude each other".into());
    }
    Ok(Command::Run(options))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&args) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Version) => {
            println!("hypertk-gallery {}", hypertk::VERSION);
            return ExitCode::SUCCESS;
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("hypertk-gallery: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let _ = hypertk::core::log::init();
    match run(options) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: Options) -> Result<i32, String> {
    let seed: Arc<[u8]> = match &options.seed {
        Some(path) => std::fs::read(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .into(),
        None => theme::DEFAULT_SEED.into(),
    };
    let palette = Palette::from_image(&seed).map_err(|e| format!("the seed image: {e}"))?;
    let app = App::new(AppOptions {
        app_id: "hypertk-gallery".into(),
        force_shm: options.shm,
        disable_accessibility: options.no_accessibility,
        ..AppOptions::default()
    })
    .map_err(|e| e.to_string())?;

    let _quit_timer = match options.seconds {
        Some(seconds) => {
            let app = app.clone();
            let timer =
                Timer::new(&app.event_loop(), move || app.quit(0)).map_err(|e| e.to_string())?;
            timer.start(Duration::from_secs_f64(seconds));
            Some(timer)
        }
        None => None,
    };

    if options.lock {
        let _lock = lock::start(&app, palette, options.unlock_after)?;
        return app.run().map_err(|e| e.to_string());
    }

    if options.services {
        let services = services::build(&app, palette, options.output.clone(), options.inhibit_idle)
            .map_err(|e| e.to_string())?;
        {
            let app = app.clone();
            services
                .window
                .window()
                .closed()
                .connect(move |_| app.quit(0))
                .detach();
        }
        log::info!("services window ready");
        let code = app.run().map_err(|e| e.to_string())?;
        services.window.close();
        return Ok(code);
    }

    let gallery =
        gallery::build(&app, palette, seed, options.output.clone()).map_err(|e| e.to_string())?;
    {
        let app = app.clone();
        gallery
            .window
            .window()
            .closed()
            .connect(move |_| app.quit(0))
            .detach();
    }
    log::info!(
        "text field ready (focus {})",
        gallery.input.item.active_focus().get_untracked()
    );
    let code = app.run().map_err(|e| e.to_string())?;
    gallery.window.close();
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        parse_args(&args)
    }

    #[test]
    fn the_command_line_is_parsed() {
        assert_eq!(
            parse(&[
                "--output",
                "HTK-2",
                "--seed",
                "wall.png",
                "--seconds",
                "2.5",
                "--shm",
                "--no-accessibility"
            ]),
            Ok(Command::Run(Options {
                output: Some("HTK-2".into()),
                seed: Some(PathBuf::from("wall.png")),
                seconds: Some(2.5),
                shm: true,
                no_accessibility: true,
                ..Options::default()
            }))
        );
        assert_eq!(
            parse(&["--lock", "--unlock-after", "3"]),
            Ok(Command::Run(Options {
                lock: true,
                unlock_after: Some(3.0),
                ..Options::default()
            }))
        );
        assert_eq!(
            parse(&["--services", "--inhibit-idle", "--output", "HTK-1"]),
            Ok(Command::Run(Options {
                services: true,
                inhibit_idle: true,
                output: Some("HTK-1".into()),
                ..Options::default()
            }))
        );
        assert!(parse(&["--inhibit-idle"]).is_err());
        assert!(parse(&["--lock", "--services"]).is_err());
        assert_eq!(parse(&[]), Ok(Command::Run(Options::default())));
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["--unlock-after", "3"]).is_err());
        assert!(parse(&["--seconds", "-1"]).is_err());
        assert!(parse(&["--seed"]).is_err());
        assert!(parse(&["--frobnicate"]).is_err());
    }
}
