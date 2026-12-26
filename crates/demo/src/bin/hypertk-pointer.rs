//! HyperTK, no upstream counterpart: drives the pointer of a compositor
//! with `zwlr_virtual_pointer_v1`, for tests in the nested test rig (which
//! has no input devices).
//!
//! Usage: `hypertk-pointer --output NAME --extent W H <step>...`, steps:
//! `move X Y` (absolute, in the output's logical pixels; `--extent` is the
//! output's logical size), `down`, `up`, `click` (left button), `wait MS`,
//! `scroll N` (N wheel notches, positive down: `axis_source` wheel and
//! `axis_discrete` with 15 per notch, libinput's angle, then `frame`), and
//! `drag X0 Y0 X1 Y1 MS` (press at the start, move in a straight line in
//! steps of 8 ms over MS milliseconds, release at the end: a fling when
//! fast). The pointer is created on the output, so positions are relative
//! to it.

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::protocols::GlobalList;
use hypertk::protocols::wayland::{
    CcWlOutput, WL_OUTPUT_INTERFACE, WlPointerAxis, WlPointerAxisSource, WlPointerButtonState,
};
use hypertk::protocols::wlr_virtual_pointer_unstable_v1::{
    CcZwlrVirtualPointerManagerV1, CcZwlrVirtualPointerV1,
    ZWLR_VIRTUAL_POINTER_MANAGER_V1_INTERFACE,
};
use hypertk::wayland_client::{Connection, Fixed};

/// `BTN_LEFT` of linux/input-event-codes.h.
const BTN_LEFT: u32 = 0x110;

const USAGE: &str = "usage: hypertk-pointer --output NAME --extent W H \
     (move X Y | down | up | click | wait MS | scroll N | drag X0 Y0 X1 Y1 MS)...";

/// The scroll distance of one wheel notch (libinput's 15 degrees).
const NOTCH_VALUE: f64 = 15.0;

/// The interval of a drag's motion events.
const DRAG_STEP: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Move(u32, u32),
    Down,
    Up,
    Click,
    Wait(u64),
    Scroll(i32),
    Drag {
        from: (u32, u32),
        to: (u32, u32),
        ms: u64,
    },
}

#[derive(Debug, PartialEq)]
struct Script {
    output: String,
    extent: (u32, u32),
    steps: Vec<Step>,
}

fn parse(args: &[String]) -> Result<Script, String> {
    let mut output = None;
    let mut extent = None;
    let mut steps = Vec::new();
    let mut iter = args.iter();
    let number = |value: Option<&String>, what: &str| -> Result<u32, String> {
        value
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.round() as u32)
            .ok_or_else(|| format!("{what} needs a non-negative number"))
    };
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--output" => output = Some(iter.next().ok_or("--output needs a name")?.clone()),
            "--extent" => {
                let w = number(iter.next(), "--extent")?;
                let h = number(iter.next(), "--extent")?;
                if w == 0 || h == 0 {
                    return Err("--extent must not be zero".into());
                }
                extent = Some((w, h));
            }
            "move" => {
                let x = number(iter.next(), "move")?;
                let y = number(iter.next(), "move")?;
                steps.push(Step::Move(x, y));
            }
            "down" => steps.push(Step::Down),
            "up" => steps.push(Step::Up),
            "click" => steps.push(Step::Click),
            "wait" => steps.push(Step::Wait(u64::from(number(iter.next(), "wait")?))),
            "scroll" => {
                let notches = iter
                    .next()
                    .and_then(|v| v.parse::<i32>().ok())
                    .filter(|n| *n != 0)
                    .ok_or("scroll needs a non-zero number of notches")?;
                steps.push(Step::Scroll(notches));
            }
            "drag" => {
                let from = (number(iter.next(), "drag")?, number(iter.next(), "drag")?);
                let to = (number(iter.next(), "drag")?, number(iter.next(), "drag")?);
                let ms = u64::from(number(iter.next(), "drag")?);
                steps.push(Step::Drag { from, to, ms });
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Script {
        output: output.ok_or("--output is required")?,
        extent: extent.ok_or("--extent is required")?,
        steps,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let script = match parse(&args) {
        Ok(script) => script,
        Err(error) => {
            eprintln!("hypertk-pointer: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&script) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hypertk-pointer: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(script: &Script) -> Result<(), String> {
    let conn = Connection::connect(None).map_err(|e| format!("connect: {e}"))?;
    let globals = GlobalList::new(&conn).map_err(|e| format!("globals: {e}"))?;
    let manager = CcZwlrVirtualPointerManagerV1::new(
        globals
            .bind(&ZWLR_VIRTUAL_POINTER_MANAGER_V1_INTERFACE, 1..=2)
            .map_err(|e| e.to_string())?,
    );
    // Find the output by its wl_output v4 name.
    let mut outputs = Vec::new();
    for info in globals.find_all("wl_output") {
        let proxy = globals
            .bind_global(&info, &WL_OUTPUT_INTERFACE, 4..=4)
            .map_err(|e| e.to_string())?;
        let output = CcWlOutput::new(proxy);
        let name: Rc<RefCell<Option<String>>> = Rc::default();
        let slot = name.clone();
        output.set_name(move |_, n| *slot.borrow_mut() = Some(n.to_owned()));
        outputs.push((output, name));
    }
    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
    let output = outputs
        .iter()
        .find(|(_, name)| name.borrow().as_deref() == Some(script.output.as_str()))
        .map(|(output, _)| output.clone())
        .ok_or_else(|| format!("no output named {}", script.output))?;
    let pointer = CcZwlrVirtualPointerV1::new(
        manager
            .send_create_virtual_pointer_with_output(None, Some(&output))
            .ok_or("create_virtual_pointer_with_output failed")?,
    );
    let start = Instant::now();
    let time = || start.elapsed().as_millis() as u32;
    let button = |state: WlPointerButtonState| {
        pointer.send_button(time(), BTN_LEFT, state);
        pointer.send_frame();
    };
    for step in &script.steps {
        match *step {
            Step::Move(x, y) => {
                pointer.send_motion_absolute(time(), x, y, script.extent.0, script.extent.1);
                pointer.send_frame();
            }
            Step::Down => button(WlPointerButtonState::PRESSED),
            Step::Up => button(WlPointerButtonState::RELEASED),
            Step::Click => {
                button(WlPointerButtonState::PRESSED);
                conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                std::thread::sleep(Duration::from_millis(30));
                button(WlPointerButtonState::RELEASED);
            }
            Step::Wait(ms) => {
                conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                std::thread::sleep(Duration::from_millis(ms));
            }
            Step::Scroll(notches) => {
                pointer.send_axis_source(WlPointerAxisSource::WHEEL);
                pointer.send_axis_discrete(
                    time(),
                    WlPointerAxis::VERTICAL_SCROLL,
                    Fixed::from_f64(NOTCH_VALUE * f64::from(notches)),
                    notches,
                );
                pointer.send_frame();
            }
            Step::Drag { from, to, ms } => {
                let motion = |x: u32, y: u32| {
                    pointer.send_motion_absolute(time(), x, y, script.extent.0, script.extent.1);
                    pointer.send_frame();
                };
                motion(from.0, from.1);
                conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                button(WlPointerButtonState::PRESSED);
                conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                let steps = (ms / DRAG_STEP.as_millis() as u64).max(1);
                for i in 1..=steps {
                    std::thread::sleep(DRAG_STEP);
                    let t = i as f64 / steps as f64;
                    let lerp = |a: u32, b: u32| {
                        (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u32
                    };
                    motion(lerp(from.0, to.0), lerp(from.1, to.1));
                    conn.flush().map_err(|e| format!("flush: {e}"))?;
                }
                button(WlPointerButtonState::RELEASED);
            }
        }
        conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
    }
    pointer.send_destroy();
    manager.send_destroy();
    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn scripts_are_parsed() {
        let script = parse(&args(&[
            "--output", "HTK-1", "--extent", "1280", "720", "move", "10.4", "20", "click", "wait",
            "50", "down", "up", "scroll", "-2", "drag", "10", "400", "10", "100", "80",
        ]))
        .unwrap();
        assert_eq!(script.output, "HTK-1");
        assert_eq!(script.extent, (1280, 720));
        assert_eq!(
            script.steps,
            [
                Step::Move(10, 20),
                Step::Click,
                Step::Wait(50),
                Step::Down,
                Step::Up,
                Step::Scroll(-2),
                Step::Drag {
                    from: (10, 400),
                    to: (10, 100),
                    ms: 80
                }
            ]
        );
        assert!(
            parse(&args(&[
                "--output", "X", "--extent", "5", "5", "scroll", "0"
            ]))
            .is_err()
        );
        assert!(
            parse(&args(&[
                "--output", "X", "--extent", "5", "5", "drag", "1", "2"
            ]))
            .is_err()
        );
        assert!(parse(&args(&["--extent", "1", "1"])).is_err());
        assert!(parse(&args(&["--output", "X"])).is_err());
        assert!(parse(&args(&["--output", "X", "--extent", "0", "5"])).is_err());
        assert!(parse(&args(&["--output", "X", "--extent", "5", "5", "move", "1"])).is_err());
    }
}
