//! HyperTK, no upstream counterpart: `hypertk-toplevel`, a plain
//! application window for the rig.
//!
//! Usage: `hypertk-toplevel [--app-id ID] [--title TEXT] [--size WxH]
//! [--color RRGGBB] [--animate] [--seconds N] [--shm]`; `--version`,
//! `--help`.
//!
//! An `xdg_toplevel` with the given app id and title (defaults
//! `org.example.HyperTkToplevel` and `HyperTK toplevel`), filled with one
//! colour (default `336699`). With `--animate` a white 48×48 square moves
//! across the window by 8 logical pixels every 50 ms, so the window's
//! content keeps changing (live thumbnails, screen capture). It logs
//! `mapped` at `info` once the compositor showed it and quits on
//! `xdg_toplevel.close`, after `--seconds`, or on SIGTERM. Shells and
//! end-to-end tests use it as "a running application" without depending
//! on any installed program.

use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use hypertk::core::geom::{Color, Size};
use hypertk::core::{Signal, Timer};
use hypertk::{App, AppOptions, Rectangle, ToplevelOptions, ToplevelWindow};

const USAGE: &str = "\
usage: hypertk-toplevel [--app-id ID] [--title TEXT] [--size WxH]
                        [--color RRGGBB] [--animate] [--seconds N] [--shm]
       hypertk-toplevel --version | --help
";

/// The parsed command line.
#[derive(Debug, PartialEq)]
struct Options {
    app_id: String,
    title: String,
    size: Size,
    color: u32,
    animate: bool,
    seconds: Option<f64>,
    shm: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            app_id: "org.example.HyperTkToplevel".into(),
            title: "HyperTK toplevel".into(),
            size: Size::new(480.0, 320.0),
            color: 0x336699,
            animate: false,
            seconds: None,
            shm: false,
        }
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run(Options),
    Version,
    Help,
}

fn parse_size(text: &str) -> Option<Size> {
    let (w, h) = text.split_once('x')?;
    let (w, h): (f32, f32) = (w.parse().ok()?, h.parse().ok()?);
    (w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0).then(|| Size::new(w, h))
}

fn parse_color(text: &str) -> Option<u32> {
    let text = text.strip_prefix('#').unwrap_or(text);
    (text.len() == 6)
        .then(|| u32::from_str_radix(text, 16).ok())
        .flatten()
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
            "--app-id" => options.app_id = value("--app-id")?,
            "--title" => options.title = value("--title")?,
            "--size" => {
                let text = value("--size")?;
                options.size =
                    parse_size(&text).ok_or_else(|| format!("--size: not WxH: {text}"))?;
            }
            "--color" => {
                let text = value("--color")?;
                options.color =
                    parse_color(&text).ok_or_else(|| format!("--color: not RRGGBB: {text}"))?;
            }
            "--animate" => options.animate = true,
            "--shm" => options.shm = true,
            "--seconds" => {
                let text = value("--seconds")?;
                let seconds = text
                    .parse()
                    .ok()
                    .filter(|s: &f64| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| format!("--seconds: not a number of seconds: {text}"))?;
                options.seconds = Some(seconds);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if options.app_id.is_empty() {
        return Err("--app-id: empty".into());
    }
    Ok(Command::Run(options))
}

fn rgb(value: u32) -> Color {
    let channel = |shift: u32| ((value >> shift) & 0xff) as f32 / 255.0;
    Color::new(channel(16), channel(8), channel(0), 1.0)
}

/// The square's x after `step` steps in a window `width` wide: it runs from
/// 0 to `width - 48` and starts again.
fn square_x(step: u64, width: f32) -> f32 {
    let span = (width - 48.0).max(1.0);
    (step as f32 * 8.0) % span
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&args) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Version) => {
            println!("hypertk-toplevel {}", hypertk::VERSION);
            return ExitCode::SUCCESS;
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("hypertk-toplevel: {error}\n{USAGE}");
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
    let app = App::new(AppOptions {
        app_id: options.app_id.clone(),
        force_shm: options.shm,
        disable_accessibility: true,
        ..AppOptions::default()
    })
    .map_err(|e| e.to_string())?;
    let window = ToplevelWindow::new(
        &app,
        ToplevelOptions {
            title: options.title.clone(),
            app_id: options.app_id.clone(),
            size: options.size,
            ..ToplevelOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;
    window.color().set(rgb(options.color));
    {
        let app = app.clone();
        window
            .close_requested()
            .connect(move |_| app.quit(0))
            .detach();
    }
    {
        let app = app.clone();
        window.closed().connect(move |_| app.quit(0)).detach();
    }

    let square = Rectangle::new();
    square.width.set(48.0);
    square.height.set(48.0);
    square.y.set(16.0);
    square.color.set(Color::new(1.0, 1.0, 1.0, 1.0));
    square.visible.set(options.animate);
    window.add(&square);

    let _animation = if options.animate {
        let step = Rc::new(Cell::new(0u64));
        let weak = window.window().downgrade();
        let square = square.clone();
        let timer = Timer::new(&app.event_loop(), move || {
            let width = weak
                .upgrade()
                .map_or(options.size.width, |window| window.size().width);
            step.set(step.get() + 1);
            square.x.set(square_x(step.get(), width));
        })
        .map_err(|e| e.to_string())?;
        timer.start_repeating(Duration::from_millis(50));
        Some(timer)
    } else {
        None
    };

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
    let _signal = {
        let app = app.clone();
        app.event_loop()
            .add_signal(Signal::Term, move |_| app.quit(0))
            .map_err(|e| e.to_string())?
    };

    let logged = Cell::new(false);
    let mapped_window = window.window().downgrade();
    let _mapped = window.window().on_frame(move |_, _| {
        if !logged.get() && mapped_window.upgrade().is_some_and(|w| w.mapped()) {
            logged.set(true);
            log::info!("mapped");
        }
    });
    let code = app.run().map_err(|e| e.to_string())?;
    window.close();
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
                "--app-id",
                "org.example.Rig",
                "--title",
                "Rig",
                "--size",
                "320x240",
                "--color",
                "#204060",
                "--animate",
                "--seconds",
                "2",
                "--shm"
            ]),
            Ok(Command::Run(Options {
                app_id: "org.example.Rig".into(),
                title: "Rig".into(),
                size: Size::new(320.0, 240.0),
                color: 0x204060,
                animate: true,
                seconds: Some(2.0),
                shm: true,
            }))
        );
        assert_eq!(parse(&[]), Ok(Command::Run(Options::default())));
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
        for bad in [
            &["--size", "0x10"][..],
            &["--size", "big"],
            &["--color", "12345"],
            &["--color", "zzzzzz"],
            &["--app-id", ""],
            &["--seconds", "-1"],
            &["--title"],
            &["--frobnicate"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn colours_are_split_into_channels() {
        assert_eq!(rgb(0xff0000), Color::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(rgb(0x0000ff), Color::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn the_square_wraps_inside_the_window() {
        assert_eq!(square_x(0, 480.0), 0.0);
        assert_eq!(square_x(3, 480.0), 24.0);
        // 432 is the span: step 54 lands on it and wraps to 0.
        assert_eq!(square_x(54, 480.0), 0.0);
        assert_eq!(square_x(55, 480.0), 8.0);
        assert!(square_x(1, 10.0) < 1.0);
    }
}
