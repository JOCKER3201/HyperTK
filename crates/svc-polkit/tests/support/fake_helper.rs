//! HyperTK, no upstream counterpart: the fake `polkit-agent-helper-1`. The
//! test binary itself acts as the helper when `HYPERTK_FAKE_POLKIT_HELPER`
//! names a scenario (`docs/api/hypertk-svc-polkit.md` section 6).
//!
//! It checks what polkit 128's helper protocol requires (exactly one
//! argument, the user name; the first stdin line is the cookie, newline
//! terminated), appends its argv, its pid and the cookie to the file named
//! by `HYPERTK_FAKE_POLKIT_LOG` (and `env` lines: the three locale variables
//! polkit's helper reads from its caller, `<unset>` when missing; `env-other`:
//! the names of all other variables it got), and plays the scenario's lines. Passwords
//! never reach the log: the scenario compares the answer itself and logs
//! only `match` or `mismatch`.
//!
//! Scenarios:
//! - `ok`: `PAM_TEXT_INFO Welcome`, `PAM_PROMPT_ECHO_OFF Password: `, reads
//!   a line; `SUCCESS` when it is `right-password`, else `PAM_ERROR_MSG
//!   Authentication failure` and `FAILURE`.
//! - `escape`: a prompt escaped as GLib's `g_strescape` documents
//!   (`Pass\tw\303\266rd:`), then waits for an answer and says `SUCCESS`.
//! - `echo`: `PAM_PROMPT_ECHO_ON login: `, then `SUCCESS` after any answer.
//! - `hang`: a prompt, then nothing until stdin closes (or SIGTERM).
//! - `crash`: exits 1 at once.
//! - `fail`: `FAILURE` alone after the cookie line, then exits (what
//!   polkit's helper writes when it cannot start PAM or is not setuid).
//! - `flood`: a 70000-byte line without a newline, then waits.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};

use hypertk_svc_polkit::helper::escape;

pub const SCENARIO_VARIABLE: &str = "HYPERTK_FAKE_POLKIT_HELPER";
pub const LOG_VARIABLE: &str = "HYPERTK_FAKE_POLKIT_LOG";

fn log(line: &str) {
    let Some(path) = std::env::var_os(LOG_VARIABLE) else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// Plays the scenario and exits.
pub fn run(scenario: OsString) -> ! {
    let scenario = scenario.to_string_lossy().into_owned();
    let args: Vec<String> = std::env::args().skip(1).collect();
    log(&format!("pid {}", std::process::id()));
    log(&format!("argv {}", args.join(" ")));
    // What polkit's helper reads from its caller, and the names of any other
    // variables (the agent starts the helper with a cleared environment).
    let variable = |name: &str| match std::env::var_os(name) {
        Some(value) => value.to_string_lossy().into_owned(),
        None => String::from("<unset>"),
    };
    log(&format!(
        "env LANG={} LANGUAGE={} LC_MESSAGES={}",
        variable("LANG"),
        variable("LANGUAGE"),
        variable("LC_MESSAGES")
    ));
    let mut others: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| {
            ![
                "LANG",
                "LANGUAGE",
                "LC_MESSAGES",
                SCENARIO_VARIABLE,
                LOG_VARIABLE,
            ]
            .contains(&name.as_str())
        })
        .collect();
    others.sort();
    log(&format!("env-other {}", others.join(" ")));
    if args.len() != 1 {
        log("bad-arguments");
        std::process::exit(2);
    }
    if scenario == "crash" {
        std::process::exit(1);
    }
    let mut stdin = BufReader::new(std::io::stdin());
    let mut cookie = String::new();
    if stdin.read_line(&mut cookie).is_err() || !cookie.ends_with('\n') {
        log("bad-cookie-line");
        std::process::exit(2);
    }
    log(&format!("cookie {}", cookie.trim_end()));

    let mut answer = String::new();
    match scenario.as_str() {
        "ok" => {
            say("PAM_TEXT_INFO Welcome");
            say("PAM_PROMPT_ECHO_OFF Password: ");
            let _ = stdin.read_line(&mut answer);
            if answer == "right-password\n" {
                log("answer match");
                say("SUCCESS");
            } else {
                log("answer mismatch");
                say("PAM_ERROR_MSG Authentication failure");
                say("FAILURE");
            }
        }
        "escape" => {
            say(&format!(
                "PAM_PROMPT_ECHO_OFF {}",
                escape("Pass\twörd:".as_bytes())
            ));
            let _ = stdin.read_line(&mut answer);
            say("SUCCESS");
        }
        "echo" => {
            say("PAM_PROMPT_ECHO_ON login: ");
            let _ = stdin.read_line(&mut answer);
            say("SUCCESS");
        }
        "hang" => {
            say("PAM_PROMPT_ECHO_OFF Password: ");
            // Until stdin closes (SIGTERM ends the process by itself).
            while stdin.read_line(&mut answer).map(|n| n > 0).unwrap_or(false) {
                answer.clear();
            }
        }
        "fail" => {
            say("FAILURE");
        }
        "flood" => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(&[b'a'; 70_000]);
            let _ = out.flush();
            drop(out);
            while stdin.read_line(&mut answer).map(|n| n > 0).unwrap_or(false) {
                answer.clear();
            }
        }
        other => {
            log(&format!("unknown-scenario {other}"));
            std::process::exit(3);
        }
    }
    std::process::exit(0);
}
