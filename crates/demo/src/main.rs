//! HyperTK's demo: a layer surface drawn with Vulkan.
//!
//! HyperTK, no upstream counterpart.
//!
//! Usage: `hypertk-demo [--layer background|bottom|top|overlay]
//! [--output NAME] [--seconds N] [--shm]`; `--version` prints
//! `hypertk-demo 0.0.1`, `--help` the usage. A 640×360 card centred on the
//! output (layer surface, no anchors, top layer by default): rounded
//! rectangles with a border and a gradient, hyper-shell's wallpaper shader
//! as a shader node, a wrapped and an elided paragraph, a button that
//! lights up under a hovering pointer (pointer cursor) and toggles on a
//! click, a finger tap or a pen tap, key events logged at `info`. Frames
//! are drawn only when the scene has damage; each one is logged at `debug`
//! (`HYPERTK_LOG=hypertk_demo=debug`). `--seconds` quits after N seconds
//! (tests).

mod ui;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use hypertk::core::Timer;
use hypertk::input::{CursorShape, InputEvent};
use hypertk::{App, AppOptions, KeyboardInteractivity, Layer, LayerWindow, LayerWindowOptions};

const USAGE: &str = "\
usage: hypertk-demo [--layer background|bottom|top|overlay] [--output NAME]
                    [--seconds N] [--shm]
       hypertk-demo --version | --help
";

/// The parsed command line.
#[derive(Debug, PartialEq)]
struct Options {
    layer: Layer,
    output: Option<String>,
    seconds: Option<f64>,
    shm: bool,
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run(Options),
    Version,
    Help,
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut options = Options {
        layer: Layer::Top,
        output: None,
        seconds: None,
        shm: false,
    };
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
            "--output" => options.output = Some(value("--output")?),
            "--seconds" => {
                let text = value("--seconds")?;
                let seconds: f64 = text
                    .parse()
                    .ok()
                    .filter(|s: &f64| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| format!("--seconds: not a number of seconds: {text}"))?;
                options.seconds = Some(seconds);
            }
            "--layer" => {
                options.layer = match value("--layer")?.as_str() {
                    "background" => Layer::Background,
                    "bottom" => Layer::Bottom,
                    "top" => Layer::Top,
                    "overlay" => Layer::Overlay,
                    other => return Err(format!("--layer: unknown layer {other}")),
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Command::Run(options))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&args) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Version) => {
            println!("hypertk-demo {}", hypertk::VERSION);
            return ExitCode::SUCCESS;
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("hypertk-demo: {error}\n{USAGE}");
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

fn run(options: Options) -> Result<i32, hypertk::Error> {
    let app = App::new(AppOptions {
        app_id: "hypertk-demo".into(),
        force_shm: options.shm,
        ..AppOptions::default()
    })?;
    let window = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: options.layer,
            size: ui::CARD_SIZE,
            keyboard: KeyboardInteractivity::OnDemand,
            namespace: "hypertk-demo".into(),
            output: options.output.clone(),
            ..LayerWindowOptions::default()
        },
    )?;

    let state = Rc::new(RefCell::new(ui::Interaction::new()));
    let card: Rc<RefCell<Option<ui::Card>>> = Rc::default();
    {
        let (card, state, fonts) = (card.clone(), state.clone(), app.fonts());
        window.on_configure(move |window, size| {
            log::info!(
                "configured: {}x{} logical at scale {}",
                size.width,
                size.height,
                window.scale()
            );
            let mut card = card.borrow_mut();
            if card.is_none() {
                let fonts = fonts.borrow();
                *card = Some(ui::Card::build(
                    &mut window.scene(),
                    &fonts,
                    &state.borrow(),
                ));
            }
        });
    }
    {
        let frames = std::cell::Cell::new(0u64);
        window
            .on_frame(move |window, time| {
                frames.set(frames.get() + 1);
                log::debug!(
                    "frame {} (target {:?}, scale {})",
                    frames.get(),
                    time.target,
                    window.scale()
                );
            })
            .detach();
    }
    {
        let (card, state, fonts) = (card.clone(), state.clone(), app.fonts());
        window
            .on_input(move |window, event| match event {
                InputEvent::Motion(motion) => {
                    let changed = state.borrow_mut().on_motion(motion);
                    if !changed {
                        return;
                    }
                    let state = state.borrow();
                    log::info!(
                        "{:?} {:?} at {:?}: hovered {}, on {}",
                        motion.device,
                        motion.action,
                        motion.position(),
                        state.hovered,
                        state.on
                    );
                    window.set_cursor(if state.hovered {
                        CursorShape::Pointer
                    } else {
                        CursorShape::Default
                    });
                    if let Some(card) = card.borrow_mut().as_mut() {
                        card.apply(&mut window.scene(), &fonts.borrow(), &state);
                    }
                }
                InputEvent::Key(key) => log::info!(
                    "key {} {:?} (modifiers {:?})",
                    key.keycode,
                    key.state,
                    key.modifiers
                ),
                _ => {}
            })
            .detach();
    }
    {
        let app = app.clone();
        window.on_closed(move |_| app.quit(0));
    }
    let _quit_timer = match options.seconds {
        Some(seconds) => {
            let app = app.clone();
            let timer = Timer::new(&app.event_loop(), move || app.quit(0))?;
            timer.start(Duration::from_secs_f64(seconds));
            Some(timer)
        }
        None => None,
    };
    let code = app.run()?;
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
                "--layer",
                "overlay",
                "--output",
                "HTK-2",
                "--seconds",
                "2.5",
                "--shm"
            ]),
            Ok(Command::Run(Options {
                layer: Layer::Overlay,
                output: Some("HTK-2".into()),
                seconds: Some(2.5),
                shm: true,
            }))
        );
        assert_eq!(
            parse(&[]),
            Ok(Command::Run(Options {
                layer: Layer::Top,
                output: None,
                seconds: None,
                shm: false,
            }))
        );
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["--layer", "middle"]).is_err());
        assert!(parse(&["--seconds", "-1"]).is_err());
        assert!(parse(&["--seconds"]).is_err());
        assert!(parse(&["--frobnicate"]).is_err());
    }
}
