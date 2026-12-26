//! HyperTK, no upstream counterpart: the worker thread of a conversation
//! and PAM's conversation function. Written from Linux-PAM's documentation
//! (`pam_start(3)`, `pam_start_confdir(3)`, `pam_authenticate(3)`,
//! `pam_acct_mgmt(3)`, `pam_setcred(3)`, `pam_end(3)`, `pam_get_item(3)`,
//! `pam_set_item(3)`, `pam_strerror(3)`, `pam_conv(3)`); the order of the
//! calls is fixed by the module docs of `conversation.rs`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use hypertk_core::Sender;
use hypertk_dbus::Secret;

use super::{Failure, Message, MessageStyle, Outcome, Stage};
use crate::abi;
use crate::library::Symbols;

/// What the worker reports to the loop's thread.
pub(super) enum Report {
    /// A message of PAM; a prompt waits for [`Control::answer`].
    Message(Message),
    /// The last report.
    Finished(Outcome),
}

/// What the loop's thread and the worker share: the pending answer and the
/// cancel flag.
pub(super) struct Control {
    slot: Mutex<Slot>,
    wake: Condvar,
}

struct Slot {
    cancelled: bool,
    answer: Option<Secret>,
}

impl Control {
    pub(super) fn new() -> Control {
        Control {
            slot: Mutex::new(Slot {
                cancelled: false,
                answer: None,
            }),
            wake: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands the answer to the waiting worker (a previous, untaken answer is
    /// dropped and so wiped).
    pub(super) fn answer(&self, answer: Secret) {
        let mut slot = self.lock();
        if slot.cancelled {
            return;
        }
        slot.answer = Some(answer);
        self.wake.notify_all();
    }

    /// Cancels: a waiting prompt is answered with `PAM_CONV_ERR`, every later
    /// conversation call fails, and the worker skips the remaining steps.
    pub(super) fn cancel(&self) {
        let mut slot = self.lock();
        slot.cancelled = true;
        slot.answer = None;
        self.wake.notify_all();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    fn clear_answer(&self) {
        self.lock().answer = None;
    }

    /// Blocks until an answer arrives (`Some`) or the conversation is
    /// cancelled (`None`).
    fn wait_answer(&self) -> Option<Secret> {
        let mut slot = self.lock();
        loop {
            if slot.cancelled {
                return None;
            }
            if let Some(answer) = slot.answer.take() {
                return Some(answer);
            }
            slot = self.wake.wait(slot).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Everything the worker needs, checked and converted on the loop's thread.
pub(super) struct Job {
    pub(super) symbols: Arc<Symbols>,
    pub(super) service: CString,
    pub(super) user: CString,
    pub(super) config_directory: Option<CString>,
    pub(super) tty: Option<CString>,
    pub(super) display: Option<CString>,
    pub(super) check_account: bool,
    /// The `pam_setcred` flag, without `PAM_SILENT`.
    pub(super) credentials: Option<c_int>,
    /// `PAM_SILENT` or 0.
    pub(super) silent: c_int,
    /// `PAM_DISALLOW_NULL_AUTHTOK` or 0.
    pub(super) disallow_empty: c_int,
}

/// What the conversation function reaches through `appdata_ptr`.
struct ConvData {
    control: Arc<Control>,
    sender: Sender<Report>,
}

/// The worker thread's body: the PAM calls, then the outcome to the loop.
pub(super) fn run(job: Job, control: Arc<Control>, sender: Sender<Report>) {
    let data = ConvData {
        control: control.clone(),
        sender: sender.clone(),
    };
    // `data` and `conv` live on this stack until after `pam_end`, as libpam
    // keeps a copy of `conv` (and so `appdata_ptr`) for the handle's life.
    let conv = abi::PamConv {
        conv: Some(converse),
        appdata_ptr: ptr::from_ref(&data).cast_mut().cast::<c_void>(),
    };
    let symbols = &*job.symbols;
    let mut handle: *mut abi::PamHandle = ptr::null_mut();
    let code = match (&job.config_directory, symbols.start_confdir) {
        (Some(directory), Some(start_confdir)) => {
            // SAFETY: every string is NUL-terminated and outlives the call;
            // `conv` and `handle` are valid for the call (and `conv` for the
            // handle's life, see above).
            unsafe {
                start_confdir(
                    job.service.as_ptr(),
                    job.user.as_ptr(),
                    &conv,
                    directory.as_ptr(),
                    &mut handle,
                )
            }
        }
        // `Conversation::start` refuses a directory without
        // `pam_start_confdir`, so `(Some(_), None)` cannot happen; it would
        // fall back to libpam's own directory.
        _ => {
            // SAFETY: as above.
            unsafe { (symbols.start)(job.service.as_ptr(), job.user.as_ptr(), &conv, &mut handle) }
        }
    };
    let outcome = if code != abi::PAM_SUCCESS || handle.is_null() {
        let code = if code == abi::PAM_SUCCESS {
            abi::PAM_SYSTEM_ERR
        } else {
            code
        };
        Outcome::Error(Failure {
            stage: Stage::Start,
            code,
            message: String::new(),
        })
    } else {
        let (outcome, last) = catch_unwind(AssertUnwindSafe(|| steps(&job, &control, handle)))
            .unwrap_or_else(|_| {
                log::error!("a PAM conversation step panicked");
                (
                    Outcome::Error(Failure {
                        stage: Stage::Start,
                        code: abi::PAM_SYSTEM_ERR,
                        message: String::from("internal error"),
                    }),
                    abi::PAM_SYSTEM_ERR,
                )
            });
        // SAFETY: `handle` came from a successful start and is ended once.
        let ended = unsafe { (symbols.end)(handle, last) };
        if ended != abi::PAM_SUCCESS {
            // The handle is gone, so `pam_strerror` gets none (libpam
            // accepts a null handle there).
            log::warn!(
                "pam_end failed: {ended} ({})",
                strerror(symbols, ptr::null_mut(), ended)
            );
        }
        outcome
    };
    drop(data);
    if control.is_cancelled() {
        log::debug!("PAM conversation cancelled; the worker is done");
        return;
    }
    match &outcome {
        Outcome::Error(failure) => log::warn!(
            "PAM failed at {:?}: {} ({})",
            failure.stage,
            failure.code,
            failure.message
        ),
        other => log::debug!("PAM conversation finished: {other:?}"),
    }
    // When the conversation is gone, the send fails and the worker just ends.
    let _ = sender.send(Report::Finished(outcome));
}

/// Steps 2 to 6 of the module docs; returns the outcome and the last PAM
/// return code (for `pam_end`).
fn steps(job: &Job, control: &Control, handle: *mut abi::PamHandle) -> (Outcome, c_int) {
    let symbols = &*job.symbols;
    let fail = |stage: Stage, code: c_int| {
        Outcome::Error(Failure {
            stage,
            code,
            message: strerror(symbols, handle, code),
        })
    };

    for (item, value) in [(abi::PAM_TTY, &job.tty), (abi::PAM_XDISPLAY, &job.display)] {
        let Some(value) = value else { continue };
        // SAFETY: `handle` is live; `value` is NUL-terminated and libpam
        // copies string items.
        let code = unsafe { (symbols.set_item)(handle, item, value.as_ptr().cast::<c_void>()) };
        if code != abi::PAM_SUCCESS {
            return (fail(Stage::Start, code), code);
        }
    }
    if control.is_cancelled() {
        return (Outcome::Cancelled, abi::PAM_SUCCESS);
    }

    let flags = job.silent | job.disallow_empty;
    // SAFETY: `handle` is live; only this thread uses it.
    let code = unsafe { (symbols.authenticate)(handle, flags) };
    if control.is_cancelled() {
        return (Outcome::Cancelled, code);
    }
    match code {
        abi::PAM_SUCCESS => {}
        abi::PAM_AUTH_ERR => return (Outcome::Failed, code),
        abi::PAM_MAXTRIES => return (Outcome::MaxTries, code),
        abi::PAM_PERM_DENIED => return (Outcome::PermissionDenied, code),
        abi::PAM_ABORT => return (Outcome::Aborted, code),
        _ => return (fail(Stage::Authenticate, code), code),
    }

    let mut item: *const c_void = ptr::null();
    // SAFETY: `handle` is live; `item` receives a pointer owned by libpam,
    // read at once below (before any other call on the handle).
    let code = unsafe { (symbols.get_item)(handle, abi::PAM_USER, &mut item) };
    if code != abi::PAM_SUCCESS {
        return (fail(Stage::Authenticate, code), code);
    }
    // SAFETY: a non-null `PAM_USER` item is a NUL-terminated string.
    let same_user =
        !item.is_null() && unsafe { CStr::from_ptr(item.cast::<c_char>()) } == job.user.as_c_str();
    if !same_user {
        return (Outcome::WrongUser, code);
    }

    let mut last = code;
    if job.check_account {
        // SAFETY: as for `pam_authenticate`.
        let code = unsafe { (symbols.acct_mgmt)(handle, flags) };
        last = code;
        if control.is_cancelled() {
            return (Outcome::Cancelled, code);
        }
        match code {
            abi::PAM_SUCCESS => {}
            abi::PAM_ACCT_EXPIRED => return (Outcome::AccountExpired, code),
            abi::PAM_NEW_AUTHTOK_REQD => return (Outcome::NewPasswordRequired, code),
            abi::PAM_PERM_DENIED => return (Outcome::PermissionDenied, code),
            abi::PAM_ABORT => return (Outcome::Aborted, code),
            _ => return (fail(Stage::Account, code), code),
        }
    }

    if let Some(credentials) = job.credentials {
        // SAFETY: as for `pam_authenticate`.
        let code = unsafe { (symbols.setcred)(handle, credentials | job.silent) };
        last = code;
        if control.is_cancelled() {
            return (Outcome::Cancelled, code);
        }
        match code {
            abi::PAM_SUCCESS => {}
            abi::PAM_ABORT => return (Outcome::Aborted, code),
            _ => return (fail(Stage::Credentials, code), code),
        }
    }

    (Outcome::Success, last)
}

/// `pam_strerror(handle, code)` as an owned string.
fn strerror(symbols: &Symbols, handle: *mut abi::PamHandle, code: c_int) -> String {
    // SAFETY: `handle` is live or null; the result is null or a
    // NUL-terminated string owned by libpam, copied at once.
    unsafe {
        let text = (symbols.strerror)(handle, code);
        if text.is_null() {
            String::new()
        } else {
            CStr::from_ptr(text).to_string_lossy().into_owned()
        }
    }
}

/// PAM's conversation function (`struct pam_conv::conv`).
unsafe extern "C" fn converse(
    num_msg: c_int,
    msg: *mut *const abi::PamMessage,
    resp: *mut *mut abi::PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    // SAFETY: the caller (libpam) passes the arguments `pam_conv(3)`
    // describes; `converse_body` checks the pointers it relies on.
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        converse_body(num_msg, msg, resp, appdata_ptr)
    }));
    result.unwrap_or_else(|_| {
        log::error!("the PAM conversation function panicked");
        abi::PAM_CONV_ERR
    })
}

/// The body of [`converse`]: see the module docs of `conversation.rs`.
///
/// # Safety
///
/// `msg` is null or points to `num_msg` pointers to `pam_message`s with
/// NUL-terminated texts; `resp` is null or writable; `appdata_ptr` is the
/// `ConvData` that [`run`] passed.
unsafe fn converse_body(
    num_msg: c_int,
    msg: *mut *const abi::PamMessage,
    resp: *mut *mut abi::PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if resp.is_null() || msg.is_null() || appdata_ptr.is_null() {
        return abi::PAM_CONV_ERR;
    }
    // SAFETY: `resp` is writable (checked non-null above).
    unsafe { resp.write(ptr::null_mut()) };
    if !(1..=abi::PAM_MAX_NUM_MSG).contains(&num_msg) {
        return abi::PAM_CONV_ERR;
    }
    // SAFETY: `appdata_ptr` is the `ConvData` on the worker's stack, alive
    // until after `pam_end`.
    let data = unsafe { &*appdata_ptr.cast::<ConvData>() };
    if data.control.is_cancelled() {
        return abi::PAM_CONV_ERR;
    }
    let count = num_msg as usize;

    let mut messages = Vec::with_capacity(count);
    for index in 0..count {
        // SAFETY: `msg` holds `num_msg` pointers (Linux-PAM's layout).
        let message = unsafe { *msg.add(index) };
        if message.is_null() {
            return abi::PAM_CONV_ERR;
        }
        // SAFETY: a non-null `pam_message` pointer from libpam.
        let (style, text) = unsafe { ((*message).msg_style, (*message).msg) };
        let style = match style {
            abi::PAM_PROMPT_ECHO_OFF => MessageStyle::PromptEchoOff,
            abi::PAM_PROMPT_ECHO_ON | abi::PAM_RADIO_TYPE => MessageStyle::PromptEchoOn,
            abi::PAM_ERROR_MSG => MessageStyle::Error,
            abi::PAM_TEXT_INFO => MessageStyle::Info,
            // Binary prompts and unknown styles.
            _ => return abi::PAM_CONV_ERR,
        };
        // SAFETY: `text` is null or NUL-terminated.
        let text = unsafe { read_text(text) };
        messages.push(Message { style, text });
    }

    let Some(mut replies) = Replies::new(count) else {
        return abi::PAM_CONV_ERR;
    };
    for (index, message) in messages.into_iter().enumerate() {
        let needs_answer = message.needs_answer();
        if needs_answer {
            data.control.clear_answer();
        }
        if data.sender.send(Report::Message(message)).is_err() {
            // The conversation is gone: `replies` wipes and frees itself.
            return abi::PAM_CONV_ERR;
        }
        if !needs_answer {
            if data.control.is_cancelled() {
                return abi::PAM_CONV_ERR;
            }
            continue;
        }
        let Some(answer) = data.control.wait_answer() else {
            return abi::PAM_CONV_ERR;
        };
        if !replies.set(index, answer.expose().as_bytes()) {
            return abi::PAM_CONV_ERR;
        }
        // `answer` drops here and wipes its buffer.
    }
    // SAFETY: `resp` is writable; libpam takes over the array.
    unsafe { resp.write(replies.into_raw()) };
    abi::PAM_SUCCESS
}

/// Reads a message text: at most `PAM_MAX_MSG_SIZE - 1` bytes, lossy UTF-8.
///
/// # Safety
///
/// `text` is null or NUL-terminated.
unsafe fn read_text(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut length = 0;
    // SAFETY: the scan stops at the terminating NUL, so it never reads past
    // the string.
    while length < abi::PAM_MAX_MSG_SIZE - 1 && unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: `length` bytes were just read.
    let bytes = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), length) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// The `calloc`ed reply array under construction. Dropped without
/// [`Replies::into_raw`] (a cancel, a refused answer, a panic), it wipes
/// every answer and frees everything.
struct Replies {
    array: *mut abi::PamResponse,
    lengths: Vec<usize>,
}

impl Replies {
    fn new(count: usize) -> Option<Replies> {
        // SAFETY: plain allocation; zeroed memory is a valid array of
        // `pam_response`s with null `resp` and zero `resp_retcode`.
        let array = unsafe { libc::calloc(count, size_of::<abi::PamResponse>()) }
            .cast::<abi::PamResponse>();
        (!array.is_null()).then(|| Replies {
            array,
            lengths: vec![0; count],
        })
    }

    /// Copies `answer` into a `malloc`ed, NUL-terminated buffer for reply
    /// `index`; false for a refused answer (too long, a NUL byte) or a
    /// failed allocation.
    fn set(&mut self, index: usize, answer: &[u8]) -> bool {
        if answer.len() > abi::PAM_MAX_RESP_SIZE - 1 || answer.contains(&0) {
            log::debug!("a PAM answer was refused (too long or a NUL byte)");
            return false;
        }
        // SAFETY: plain allocation.
        let buffer = unsafe { libc::malloc(answer.len() + 1) }.cast::<u8>();
        if buffer.is_null() {
            return false;
        }
        // SAFETY: `buffer` has `answer.len() + 1` bytes; `index` is below the
        // array's length (one reply per message).
        unsafe {
            ptr::copy_nonoverlapping(answer.as_ptr(), buffer, answer.len());
            buffer.add(answer.len()).write(0);
            (*self.array.add(index)).resp = buffer.cast::<c_char>();
        }
        self.lengths[index] = answer.len() + 1;
        true
    }

    /// Hands the array to libpam (which frees it and every `resp`).
    fn into_raw(self) -> *mut abi::PamResponse {
        let array = self.array;
        std::mem::forget(self);
        array
    }
}

impl Drop for Replies {
    fn drop(&mut self) {
        for (index, &length) in self.lengths.iter().enumerate() {
            // SAFETY: `index` is within the array; a non-null `resp` is a
            // `malloc`ed buffer of `length` bytes written by `set`.
            unsafe {
                let reply = &mut *self.array.add(index);
                if reply.resp.is_null() {
                    continue;
                }
                wipe(reply.resp.cast::<u8>(), length);
                libc::free(reply.resp.cast::<c_void>());
                reply.resp = ptr::null_mut();
            }
        }
        // SAFETY: the array came from `calloc` and is freed once.
        unsafe { libc::free(self.array.cast::<c_void>()) };
    }
}

/// Overwrites `length` bytes at `buffer` with zeros; volatile writes, so the
/// optimiser keeps them although the buffer is freed right after.
///
/// # Safety
///
/// `buffer` is valid for `length` bytes of writes.
unsafe fn wipe(buffer: *mut u8, length: usize) {
    for offset in 0..length {
        // SAFETY: within the buffer, as the caller promises.
        unsafe { ptr::write_volatile(buffer.add(offset), 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}
