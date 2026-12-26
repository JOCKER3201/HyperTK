//! HyperTK, no upstream counterpart: a scripted stand-in for libpam, built
//! by the tests of `hypertk-svc-pam` and loaded by path
//! (`docs/api/hypertk-svc-pam.md`, section 5). Never a real conversation:
//! every answer is compared with the script, nothing reaches a real
//! account or a real PAM service.
//!
//! The application ABI it exports is restated from Linux-PAM's
//! documentation (the Linux-PAM Application Developers' Guide and the
//! manual pages of the functions below; Linux-PAM, BSD-3-Clause option of
//! its dual license), like `src/abi.rs`; no Linux-PAM header is part of
//! this repository. It depends on `std` only.
//!
//! Variants (cfgs): `fake_pam_no_confdir` leaves out `pam_start_confdir`,
//! `fake_pam_no_setcred` leaves out `pam_setcred`.
//!
//! A script is read at the start (`<confdir>/<service>`, or the compiled-in
//! `HYPERTK_FAKE_PAM_DIR` for `pam_start`); the transcript goes to
//! `<script>.log`, one flushed line per call. The transcript never holds an
//! answer or its length.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

// The ABI, restated (the same values as `src/abi.rs`).

const PAM_SUCCESS: c_int = 0;
const PAM_SYSTEM_ERR: c_int = 4;
const PAM_BUF_ERR: c_int = 5;
const PAM_AUTH_ERR: c_int = 7;
const PAM_USER_UNKNOWN: c_int = 10;
const PAM_BAD_ITEM: c_int = 29;

const PAM_SERVICE: c_int = 1;
const PAM_USER: c_int = 2;
const PAM_TTY: c_int = 3;
const PAM_AUTHTOK: c_int = 6;
const PAM_OLDAUTHTOK: c_int = 7;
const PAM_XDISPLAY: c_int = 11;

const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

const PAM_MAX_RESP_SIZE: usize = 512;

/// The code names a script may use, with their values.
const CODE_NAMES: &[(&str, c_int)] = &[
    ("PAM_SUCCESS", 0),
    ("PAM_OPEN_ERR", 1),
    ("PAM_SYMBOL_ERR", 2),
    ("PAM_SERVICE_ERR", 3),
    ("PAM_SYSTEM_ERR", 4),
    ("PAM_BUF_ERR", 5),
    ("PAM_PERM_DENIED", 6),
    ("PAM_AUTH_ERR", 7),
    ("PAM_CRED_INSUFFICIENT", 8),
    ("PAM_AUTHINFO_UNAVAIL", 9),
    ("PAM_USER_UNKNOWN", 10),
    ("PAM_MAXTRIES", 11),
    ("PAM_NEW_AUTHTOK_REQD", 12),
    ("PAM_ACCT_EXPIRED", 13),
    ("PAM_SESSION_ERR", 14),
    ("PAM_CRED_UNAVAIL", 15),
    ("PAM_CRED_EXPIRED", 16),
    ("PAM_CRED_ERR", 17),
    ("PAM_NO_MODULE_DATA", 18),
    ("PAM_CONV_ERR", 19),
    ("PAM_AUTHTOK_ERR", 20),
    ("PAM_AUTHTOK_RECOVERY_ERR", 21),
    ("PAM_AUTHTOK_LOCK_BUSY", 22),
    ("PAM_AUTHTOK_DISABLE_AGING", 23),
    ("PAM_TRY_AGAIN", 24),
    ("PAM_IGNORE", 25),
    ("PAM_ABORT", 26),
    ("PAM_AUTHTOK_EXPIRED", 27),
    ("PAM_MODULE_UNKNOWN", 28),
    ("PAM_BAD_ITEM", 29),
    ("PAM_CONV_AGAIN", 30),
    ("PAM_INCOMPLETE", 31),
];

/// `struct pam_message`.
#[repr(C)]
pub struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

/// `struct pam_response`.
#[repr(C)]
pub struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

/// The conversation function of `struct pam_conv`.
type ConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

/// `struct pam_conv`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PamConv {
    conv: Option<ConvFn>,
    appdata_ptr: *mut c_void,
}

unsafe extern "C" {
    fn free(pointer: *mut c_void);
}

// Scripts.

/// One message of a conversation call.
enum Item {
    Info(CString),
    Error(CString),
    Prompt {
        echo: bool,
        text: CString,
        expect: Vec<u8>,
        otherwise: c_int,
    },
}

/// One directive of a section.
enum Step {
    Call(Vec<Item>),
    SetUser(CString),
    Sleep(u64),
    ExpectFlags(c_int),
    Return(c_int),
}

#[derive(Default)]
struct Script {
    start: Option<c_int>,
    user: Option<CString>,
    auth: Option<Vec<Step>>,
    acct: Option<Vec<Step>>,
    setcred: Option<Vec<Step>>,
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Text(Vec<u8>),
    Bar,
}

fn tokenize(line: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == '#' {
            break;
        }
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '|' {
            chars.next();
            tokens.push(Token::Bar);
            continue;
        }
        if c == '"' {
            chars.next();
            let mut text = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some('"') => text.push('"'),
                        Some('\\') => text.push('\\'),
                        Some('n') => text.push('\n'),
                        other => return Err(format!("bad escape {other:?}")),
                    },
                    c => text.push(c),
                }
            }
            if !closed {
                return Err(String::from("unterminated string"));
            }
            tokens.push(Token::Text(text.into_bytes()));
            continue;
        }
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == '|' || c == '"' || c == '#' {
                break;
            }
            word.push(c);
            chars.next();
        }
        tokens.push(Token::Word(word));
    }
    Ok(tokens)
}

fn parse_code(token: Option<&Token>) -> Result<c_int, String> {
    match token {
        Some(Token::Word(word)) => CODE_NAMES
            .iter()
            .find(|(name, _)| name == word)
            .map(|(_, code)| *code)
            .or_else(|| word.parse().ok())
            .ok_or_else(|| format!("unknown code {word}")),
        other => Err(format!("expected a code, got {other:?}")),
    }
}

fn parse_text(token: Option<&Token>) -> Result<CString, String> {
    match token {
        Some(Token::Text(text)) => {
            CString::new(text.clone()).map_err(|_| String::from("a NUL byte in a string"))
        }
        other => Err(format!("expected a string, got {other:?}")),
    }
}

fn parse_number(token: Option<&Token>) -> Result<u64, String> {
    match token {
        Some(Token::Word(word)) => word.parse().map_err(|_| format!("bad number {word}")),
        other => Err(format!("expected a number, got {other:?}")),
    }
}

/// Parses one item (`info`, `error`, `prompt-off`, `prompt-on`) from
/// `tokens`, returning it and the number of tokens used.
fn parse_item(tokens: &[Token]) -> Result<(Item, usize), String> {
    let Some(Token::Word(kind)) = tokens.first() else {
        return Err(String::from("expected an item"));
    };
    match kind.as_str() {
        "info" => Ok((Item::Info(parse_text(tokens.get(1))?), 2)),
        "error" => Ok((Item::Error(parse_text(tokens.get(1))?), 2)),
        "prompt-off" | "prompt-on" => {
            let text = parse_text(tokens.get(1))?;
            if tokens.get(2) != Some(&Token::Word(String::from("expect"))) {
                return Err(String::from("a prompt needs `expect`"));
            }
            let expect = parse_text(tokens.get(3))?.into_bytes();
            let (otherwise, used) = if tokens.get(4) == Some(&Token::Word(String::from("else"))) {
                (parse_code(tokens.get(5))?, 6)
            } else {
                (PAM_AUTH_ERR, 4)
            };
            Ok((
                Item::Prompt {
                    echo: kind == "prompt-on",
                    text,
                    expect,
                    otherwise,
                },
                used,
            ))
        }
        other => Err(format!("unknown item {other}")),
    }
}

fn parse_script(text: &str) -> Result<Script, String> {
    let mut script = Script::default();
    // Which section the steps go to: 0 none, 1 auth, 2 acct, 3 setcred.
    let mut section = 0;
    for (number, line) in text.lines().enumerate() {
        let tokens = tokenize(line).map_err(|error| format!("line {}: {error}", number + 1))?;
        let Some(Token::Word(directive)) = tokens.first() else {
            if tokens.is_empty() {
                continue;
            }
            return Err(format!("line {}: expected a directive", number + 1));
        };
        let at = |error: String| format!("line {}: {error}", number + 1);
        let step = match directive.as_str() {
            "start" => {
                script.start = Some(parse_code(tokens.get(1)).map_err(at)?);
                continue;
            }
            "user" => {
                script.user = Some(parse_text(tokens.get(1)).map_err(at)?);
                continue;
            }
            "auth" => {
                section = 1;
                script.auth.get_or_insert_with(Vec::new);
                continue;
            }
            "acct" => {
                section = 2;
                script.acct.get_or_insert_with(Vec::new);
                continue;
            }
            "setcred" => {
                section = 3;
                script.setcred.get_or_insert_with(Vec::new);
                continue;
            }
            "info" | "error" | "prompt-off" | "prompt-on" => {
                let (item, used) = parse_item(&tokens).map_err(at)?;
                if used != tokens.len() {
                    return Err(at(String::from("trailing tokens")));
                }
                Step::Call(vec![item])
            }
            "call" => {
                let mut items = Vec::new();
                let mut rest = &tokens[1..];
                loop {
                    let (item, used) = parse_item(rest).map_err(at)?;
                    items.push(item);
                    rest = &rest[used..];
                    match rest.first() {
                        None => break,
                        Some(Token::Bar) => rest = &rest[1..],
                        Some(other) => return Err(at(format!("unexpected {other:?}"))),
                    }
                }
                Step::Call(items)
            }
            "set-user" => Step::SetUser(parse_text(tokens.get(1)).map_err(at)?),
            "sleep" => Step::Sleep(parse_number(tokens.get(1)).map_err(at)?),
            "expect-flags" => Step::ExpectFlags(parse_code(tokens.get(1)).map_err(at)?),
            "return" => Step::Return(parse_code(tokens.get(1)).map_err(at)?),
            other => return Err(at(format!("unknown directive {other}"))),
        };
        let steps = match section {
            1 => script.auth.as_mut(),
            2 => script.acct.as_mut(),
            3 => script.setcred.as_mut(),
            _ => None,
        };
        match steps {
            Some(steps) => steps.push(step),
            None => return Err(at(String::from("a step outside a section"))),
        }
    }
    Ok(script)
}

// Handles.

/// What `pam_handle_t` points to here.
struct Handle {
    script: Script,
    log: PathBuf,
    conv: PamConv,
    service: CString,
    /// `PAM_USER` (what `pam_get_item` returns).
    user: CString,
    /// The user `pam_start` got.
    start_user: CString,
    tty: Option<CString>,
    display: Option<CString>,
}

/// Appends one line to the transcript, flushed at once (one `write`).
fn transcript(log: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

/// # Safety
///
/// `pointer` is null or NUL-terminated.
unsafe fn read_c(pointer: *const c_char) -> Option<CString> {
    // SAFETY: as the caller promises.
    (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) }.to_owned())
}

/// The common part of `pam_start` and `pam_start_confdir`.
///
/// # Safety
///
/// The pointers are as `pam_start(3)` describes.
unsafe fn start(
    service: *const c_char,
    user: *const c_char,
    conv: *const PamConv,
    directory: Option<PathBuf>,
    confdir: bool,
    pamh: *mut *mut c_void,
) -> c_int {
    if pamh.is_null() {
        return PAM_SYSTEM_ERR;
    }
    // SAFETY: `pamh` is writable.
    unsafe { pamh.write(ptr::null_mut()) };
    // SAFETY: the strings are NUL-terminated or null.
    let (Some(service), user) = (unsafe { read_c(service) }, unsafe { read_c(user) }) else {
        return PAM_SYSTEM_ERR;
    };
    let Some(directory) = directory else {
        return PAM_SYSTEM_ERR;
    };
    let script_path = directory.join(service.to_string_lossy().as_ref());
    let mut log = script_path.clone().into_os_string();
    log.push(".log");
    let log = PathBuf::from(log);
    transcript(
        &log,
        &format!(
            "start service={} user={} confdir={}",
            service.to_string_lossy(),
            user.as_deref()
                .map(CStr::to_string_lossy)
                .unwrap_or_default(),
            if confdir { "yes" } else { "no" }
        ),
    );
    let Ok(text) = std::fs::read_to_string(&script_path) else {
        return PAM_SYSTEM_ERR;
    };
    let script = match parse_script(&text) {
        Ok(script) => script,
        Err(error) => {
            transcript(&log, &format!("violation script: {error}"));
            return PAM_SYSTEM_ERR;
        }
    };
    if let Some(code) = script.start
        && code != PAM_SUCCESS
    {
        return code;
    }
    if conv.is_null() {
        transcript(&log, "violation conv: null");
        return PAM_SYSTEM_ERR;
    }
    let user = user.unwrap_or_default();
    let handle = Box::new(Handle {
        script,
        log,
        // SAFETY: `conv` is non-null; libpam keeps a copy of it.
        conv: unsafe { *conv },
        service,
        user: user.clone(),
        start_user: user,
        tty: None,
        display: None,
    });
    // SAFETY: `pamh` is writable.
    unsafe { pamh.write(Box::into_raw(handle).cast()) };
    PAM_SUCCESS
}

/// `pam_start(3)`; the script comes from the compiled-in directory.
///
/// # Safety
///
/// As `pam_start(3)` describes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_start(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const PamConv,
    pamh: *mut *mut c_void,
) -> c_int {
    let directory = option_env!("HYPERTK_FAKE_PAM_DIR").map(PathBuf::from);
    // SAFETY: the caller's pointers, passed on.
    unsafe { start(service_name, user, pam_conversation, directory, false, pamh) }
}

/// `pam_start_confdir(3)`; the script comes from `confdir`.
///
/// # Safety
///
/// As `pam_start_confdir(3)` describes.
#[cfg(not(fake_pam_no_confdir))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_start_confdir(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const PamConv,
    confdir: *const c_char,
    pamh: *mut *mut c_void,
) -> c_int {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: `confdir` is NUL-terminated or null.
    let directory = unsafe { read_c(confdir) }
        .map(|directory| PathBuf::from(std::ffi::OsStr::from_bytes(directory.as_bytes())));
    // SAFETY: the caller's pointers, passed on.
    unsafe { start(service_name, user, pam_conversation, directory, true, pamh) }
}

/// The handle behind `pamh`, or `None` for a null one.
///
/// # Safety
///
/// `pamh` is null or a handle from `start` that was not ended.
unsafe fn handle<'a>(pamh: *mut c_void) -> Option<&'a mut Handle> {
    // SAFETY: as the caller promises; one thread uses a handle at a time.
    unsafe { pamh.cast::<Handle>().as_mut() }
}

/// Wipes and frees the replies of one call.
///
/// # Safety
///
/// `replies` is null or a `malloc`ed array of `count` responses.
unsafe fn free_replies(replies: *mut PamResponse, count: usize) {
    if replies.is_null() {
        return;
    }
    for index in 0..count {
        // SAFETY: within the array.
        let reply = unsafe { &mut *replies.add(index) };
        if !reply.resp.is_null() {
            let mut length = 0;
            // SAFETY: the scan is bounded by the largest allowed response,
            // and a reply that is not terminated within it was refused
            // before this point, so it never reads past a valid reply.
            while length < PAM_MAX_RESP_SIZE && unsafe { *reply.resp.add(length) } != 0 {
                length += 1;
            }
            for offset in 0..length {
                // SAFETY: within the reply.
                unsafe { ptr::write_volatile(reply.resp.add(offset), 0) };
            }
            // SAFETY: the reply came from `malloc`.
            unsafe { free(reply.resp.cast()) };
            reply.resp = ptr::null_mut();
        }
    }
    // SAFETY: the array came from `malloc`/`calloc`.
    unsafe { free(replies.cast()) };
}

/// One conversation call with `items`; returns the section's result when
/// it must end there (`None`: go on).
fn call(handle: &Handle, items: &[Item]) -> Option<c_int> {
    let messages: Vec<PamMessage> = items
        .iter()
        .map(|item| match item {
            Item::Info(text) => PamMessage {
                msg_style: PAM_TEXT_INFO,
                msg: text.as_ptr(),
            },
            Item::Error(text) => PamMessage {
                msg_style: PAM_ERROR_MSG,
                msg: text.as_ptr(),
            },
            Item::Prompt { echo, text, .. } => PamMessage {
                msg_style: if *echo {
                    PAM_PROMPT_ECHO_ON
                } else {
                    PAM_PROMPT_ECHO_OFF
                },
                msg: text.as_ptr(),
            },
        })
        .collect();
    let mut pointers: Vec<*const PamMessage> = messages.iter().map(ptr::from_ref).collect();
    let Some(conv) = handle.conv.conv else {
        transcript(&handle.log, "violation conv: no function");
        return Some(PAM_BUF_ERR);
    };
    let mut replies: *mut PamResponse = ptr::null_mut();
    // SAFETY: the messages and their texts live until after the call.
    let result = unsafe {
        conv(
            items.len() as c_int,
            pointers.as_mut_ptr(),
            &mut replies,
            handle.conv.appdata_ptr,
        )
    };
    transcript(
        &handle.log,
        &format!("conv messages={} result={result}", items.len()),
    );
    if result != PAM_SUCCESS {
        if !replies.is_null() {
            transcript(&handle.log, "violation replies on a failed call");
            // SAFETY: what the application gave back, freed as libpam would.
            unsafe { free_replies(replies, items.len()) };
            return Some(PAM_BUF_ERR);
        }
        return Some(result);
    }
    if replies.is_null() {
        transcript(&handle.log, "violation replies: null");
        return Some(PAM_BUF_ERR);
    }
    let mut violation = None;
    let mut mismatch = None;
    for (index, item) in items.iter().enumerate() {
        // SAFETY: the application returned an array of one response per
        // message.
        let reply = unsafe { &*replies.add(index) };
        if reply.resp_retcode != 0 {
            violation.get_or_insert("resp_retcode");
            continue;
        }
        match item {
            Item::Prompt {
                expect, otherwise, ..
            } => {
                if reply.resp.is_null() {
                    violation.get_or_insert("resp: null for a prompt");
                    continue;
                }
                let mut length = 0;
                // SAFETY: bounded scan of a `malloc`ed reply.
                while length < PAM_MAX_RESP_SIZE && unsafe { *reply.resp.add(length) } != 0 {
                    length += 1;
                }
                if length == PAM_MAX_RESP_SIZE {
                    violation.get_or_insert("resp: not terminated");
                    continue;
                }
                // SAFETY: `length` bytes were just read.
                let answer = unsafe { std::slice::from_raw_parts(reply.resp.cast::<u8>(), length) };
                let matches = answer == expect.as_slice();
                transcript(
                    &handle.log,
                    &format!(
                        "answer {index} {}",
                        if matches { "match" } else { "mismatch" }
                    ),
                );
                if !matches {
                    mismatch.get_or_insert(*otherwise);
                }
            }
            _ => {
                if !reply.resp.is_null() {
                    violation.get_or_insert("resp: set for a message without an answer");
                }
            }
        }
    }
    // SAFETY: the replies came from `malloc`/`calloc` (a pointer from
    // elsewhere crashes here, which fails the test as it should).
    unsafe { free_replies(replies, items.len()) };
    if let Some(what) = violation {
        transcript(&handle.log, &format!("violation {what}"));
        return Some(PAM_BUF_ERR);
    }
    mismatch
}

/// Runs a section (a missing one succeeds without a conversation).
fn run_section(handle: &mut Handle, which: u8, flags: c_int) -> c_int {
    let steps = match which {
        1 => handle.script.auth.take(),
        2 => handle.script.acct.take(),
        _ => handle.script.setcred.take(),
    };
    let Some(steps) = steps else {
        return PAM_SUCCESS;
    };
    let mut result = PAM_SUCCESS;
    for step in &steps {
        match step {
            Step::Call(items) => {
                if let Some(code) = call(handle, items) {
                    result = code;
                    break;
                }
            }
            Step::SetUser(user) => handle.user = user.clone(),
            Step::Sleep(milliseconds) => std::thread::sleep(Duration::from_millis(*milliseconds)),
            Step::ExpectFlags(expected) => {
                if flags != *expected {
                    transcript(
                        &handle.log,
                        &format!("violation flags {flags} expected {expected}"),
                    );
                    result = PAM_SYSTEM_ERR;
                    break;
                }
            }
            Step::Return(code) => {
                result = *code;
                break;
            }
        }
    }
    // Put the section back, so that a second call runs it again.
    match which {
        1 => handle.script.auth = Some(steps),
        2 => handle.script.acct = Some(steps),
        _ => handle.script.setcred = Some(steps),
    }
    result
}

/// `pam_authenticate(3)`.
///
/// # Safety
///
/// `pamh` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int {
    // SAFETY: as the caller promises.
    let Some(handle) = (unsafe { handle(pamh) }) else {
        return PAM_SYSTEM_ERR;
    };
    transcript(&handle.log, &format!("authenticate flags={flags}"));
    if let Some(expected) = &handle.script.user
        && *expected != handle.start_user
    {
        return PAM_USER_UNKNOWN;
    }
    run_section(handle, 1, flags)
}

/// `pam_acct_mgmt(3)`.
///
/// # Safety
///
/// `pamh` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_acct_mgmt(pamh: *mut c_void, flags: c_int) -> c_int {
    // SAFETY: as the caller promises.
    let Some(handle) = (unsafe { handle(pamh) }) else {
        return PAM_SYSTEM_ERR;
    };
    transcript(&handle.log, &format!("acct_mgmt flags={flags}"));
    run_section(handle, 2, flags)
}

/// `pam_setcred(3)`.
///
/// # Safety
///
/// `pamh` is a live handle.
#[cfg(not(fake_pam_no_setcred))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_setcred(pamh: *mut c_void, flags: c_int) -> c_int {
    // SAFETY: as the caller promises.
    let Some(handle) = (unsafe { handle(pamh) }) else {
        return PAM_SYSTEM_ERR;
    };
    transcript(&handle.log, &format!("setcred flags={flags}"));
    run_section(handle, 3, flags)
}

/// `pam_end(3)`.
///
/// # Safety
///
/// `pamh` is a live handle; it is freed here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_end(pamh: *mut c_void, pam_status: c_int) -> c_int {
    if pamh.is_null() {
        return PAM_SYSTEM_ERR;
    }
    // SAFETY: the handle came from `Box::into_raw` in `start` and is ended
    // once.
    let handle = unsafe { Box::from_raw(pamh.cast::<Handle>()) };
    transcript(&handle.log, &format!("end status={pam_status}"));
    PAM_SUCCESS
}

/// `pam_strerror(3)`: `"fake pam error <code>"`, static strings.
///
/// # Safety
///
/// Any handle (unused).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_strerror(_pamh: *mut c_void, errnum: c_int) -> *const c_char {
    static TEXTS: OnceLock<Mutex<HashMap<c_int, &'static CStr>>> = OnceLock::new();
    let mut texts = TEXTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    texts
        .entry(errnum)
        .or_insert_with(|| {
            let text = CString::new(format!("fake pam error {errnum}")).unwrap_or_default();
            Box::leak(text.into_boxed_c_str())
        })
        .as_ptr()
}

/// `pam_get_item(3)`.
///
/// # Safety
///
/// `pamh` is a live handle; `item` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_get_item(
    pamh: *const c_void,
    item_type: c_int,
    item: *mut *const c_void,
) -> c_int {
    // SAFETY: as the caller promises.
    let Some(handle) = (unsafe { handle(pamh.cast_mut()) }) else {
        return PAM_SYSTEM_ERR;
    };
    transcript(&handle.log, &format!("get_item {item_type}"));
    if item.is_null() {
        return PAM_SYSTEM_ERR;
    }
    let value = match item_type {
        PAM_SERVICE => handle.service.as_ptr(),
        PAM_USER => handle.user.as_ptr(),
        PAM_TTY => handle.tty.as_ref().map_or(ptr::null(), |tty| tty.as_ptr()),
        PAM_XDISPLAY => handle
            .display
            .as_ref()
            .map_or(ptr::null(), |display| display.as_ptr()),
        _ => ptr::null(),
    };
    // SAFETY: `item` is writable.
    unsafe { item.write(value.cast()) };
    PAM_SUCCESS
}

/// `pam_set_item(3)` for the string items.
///
/// # Safety
///
/// `pamh` is a live handle; `item` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_set_item(
    pamh: *mut c_void,
    item_type: c_int,
    item: *const c_void,
) -> c_int {
    // SAFETY: as the caller promises.
    let Some(handle) = (unsafe { handle(pamh) }) else {
        return PAM_SYSTEM_ERR;
    };
    // SAFETY: a string item.
    let value = unsafe { read_c(item.cast()) };
    let shown = match item_type {
        PAM_AUTHTOK | PAM_OLDAUTHTOK => String::from("<hidden>"),
        _ => value
            .as_deref()
            .map(CStr::to_string_lossy)
            .unwrap_or_default()
            .into_owned(),
    };
    transcript(&handle.log, &format!("set_item {item_type} \"{shown}\""));
    match item_type {
        PAM_USER => handle.user = value.unwrap_or_default(),
        PAM_TTY => handle.tty = value,
        PAM_XDISPLAY => handle.display = value,
        PAM_SERVICE => handle.service = value.unwrap_or_default(),
        _ => return PAM_BAD_ITEM,
    }
    PAM_SUCCESS
}
