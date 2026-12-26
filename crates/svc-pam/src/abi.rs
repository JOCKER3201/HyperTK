//! Linux-PAM's application ABI, restated from Linux-PAM's documentation.
//!
//! Written from the Linux-PAM Application Developers' Guide and the manual
//! pages of the functions named below (Linux-PAM, BSD-3-Clause option of
//! its dual license; see `LICENSES/BSD-3-Clause-Linux-PAM.txt`): the values
//! of the public headers `security/_pam_types.h` and `security/pam_appl.h`,
//! which are not part of this repository. Final (written by the contract
//! phase); the fake libpam of the tests restates the same values in its own
//! file.

use std::ffi::{c_char, c_int, c_void};

// Return codes (`_pam_types.h`).

/// Successful function return.
pub const PAM_SUCCESS: c_int = 0;
/// `dlopen()` failure when dynamically loading a service module.
pub const PAM_OPEN_ERR: c_int = 1;
/// Symbol not found.
pub const PAM_SYMBOL_ERR: c_int = 2;
/// Error in service module.
pub const PAM_SERVICE_ERR: c_int = 3;
/// System error.
pub const PAM_SYSTEM_ERR: c_int = 4;
/// Memory buffer error.
pub const PAM_BUF_ERR: c_int = 5;
/// Permission denied.
pub const PAM_PERM_DENIED: c_int = 6;
/// Authentication failure.
pub const PAM_AUTH_ERR: c_int = 7;
/// Cannot access authentication data due to insufficient credentials.
pub const PAM_CRED_INSUFFICIENT: c_int = 8;
/// Underlying authentication service cannot retrieve authentication information.
pub const PAM_AUTHINFO_UNAVAIL: c_int = 9;
/// User not known to the underlying authentication module.
pub const PAM_USER_UNKNOWN: c_int = 10;
/// An authentication service has maintained a retry count which has been reached.
pub const PAM_MAXTRIES: c_int = 11;
/// New authentication token required (account management).
pub const PAM_NEW_AUTHTOK_REQD: c_int = 12;
/// User account has expired.
pub const PAM_ACCT_EXPIRED: c_int = 13;
/// Cannot make/remove an entry for the specified session.
pub const PAM_SESSION_ERR: c_int = 14;
/// Underlying authentication service cannot retrieve user credentials.
pub const PAM_CRED_UNAVAIL: c_int = 15;
/// User credentials expired.
pub const PAM_CRED_EXPIRED: c_int = 16;
/// Failure setting user credentials.
pub const PAM_CRED_ERR: c_int = 17;
/// No module specific data is present.
pub const PAM_NO_MODULE_DATA: c_int = 18;
/// Conversation error.
pub const PAM_CONV_ERR: c_int = 19;
/// Authentication token manipulation error.
pub const PAM_AUTHTOK_ERR: c_int = 20;
/// Authentication information cannot be recovered.
pub const PAM_AUTHTOK_RECOVERY_ERR: c_int = 21;
/// Authentication token lock busy.
pub const PAM_AUTHTOK_LOCK_BUSY: c_int = 22;
/// Authentication token aging disabled.
pub const PAM_AUTHTOK_DISABLE_AGING: c_int = 23;
/// Preliminary check by password service.
pub const PAM_TRY_AGAIN: c_int = 24;
/// Ignore underlying account module regardless of whether the control flag
/// is required, optional, or sufficient.
pub const PAM_IGNORE: c_int = 25;
/// Critical error (the module wants the application to exit immediately).
pub const PAM_ABORT: c_int = 26;
/// User's authentication token has expired.
pub const PAM_AUTHTOK_EXPIRED: c_int = 27;
/// Module is not known.
pub const PAM_MODULE_UNKNOWN: c_int = 28;
/// Bad item passed to `pam_*_item()`.
pub const PAM_BAD_ITEM: c_int = 29;
/// Conversation function is event driven and data is not available yet.
pub const PAM_CONV_AGAIN: c_int = 30;
/// Please call this function again to complete the authentication stack.
pub const PAM_INCOMPLETE: c_int = 31;

// Flags (`_pam_types.h`).

/// Authentication service should not generate any messages.
pub const PAM_SILENT: c_int = 0x8000;
/// `pam_authenticate`: fail if the user has no authentication token.
pub const PAM_DISALLOW_NULL_AUTHTOK: c_int = 0x0001;
/// `pam_setcred`: set user credentials for an authentication service.
pub const PAM_ESTABLISH_CRED: c_int = 0x0002;
/// `pam_setcred`: delete user credentials associated with an authentication service.
pub const PAM_DELETE_CRED: c_int = 0x0004;
/// `pam_setcred`: reinitialize user credentials.
pub const PAM_REINITIALIZE_CRED: c_int = 0x0008;
/// `pam_setcred`: extend lifetime of user credentials.
pub const PAM_REFRESH_CRED: c_int = 0x0010;
/// `pam_chauthtok`: change only expired authentication tokens (unused here).
pub const PAM_CHANGE_EXPIRED_AUTHTOK: c_int = 0x0020;

// Item types (`_pam_types.h`).

/// The service name.
pub const PAM_SERVICE: c_int = 1;
/// The user name.
pub const PAM_USER: c_int = 2;
/// The tty name.
pub const PAM_TTY: c_int = 3;
/// The remote host name.
pub const PAM_RHOST: c_int = 4;
/// The `pam_conv` structure.
pub const PAM_CONV: c_int = 5;
/// The authentication token (password).
pub const PAM_AUTHTOK: c_int = 6;
/// The old authentication token.
pub const PAM_OLDAUTHTOK: c_int = 7;
/// The remote user name.
pub const PAM_RUSER: c_int = 8;
/// The prompt for getting a username (Linux-PAM extension).
pub const PAM_USER_PROMPT: c_int = 9;
/// The failure delay callback (Linux-PAM extension).
pub const PAM_FAIL_DELAY: c_int = 10;
/// The X display name (Linux-PAM extension).
pub const PAM_XDISPLAY: c_int = 11;
/// X authentication data (Linux-PAM extension).
pub const PAM_XAUTHDATA: c_int = 12;
/// The type of the authentication token (Linux-PAM extension).
pub const PAM_AUTHTOK_TYPE: c_int = 13;

// Message styles (`pam_appl.h`).

/// Obtain a string without echoing any text.
pub const PAM_PROMPT_ECHO_OFF: c_int = 1;
/// Obtain a string whilst echoing text.
pub const PAM_PROMPT_ECHO_ON: c_int = 2;
/// Display an error message.
pub const PAM_ERROR_MSG: c_int = 3;
/// Display some text.
pub const PAM_TEXT_INFO: c_int = 4;
/// Linux-PAM extension: a yes/no style question (answered like
/// `PAM_PROMPT_ECHO_ON`).
pub const PAM_RADIO_TYPE: c_int = 5;
/// Linux-PAM extension: a binary prompt (refused: the conversation fails
/// with `PAM_CONV_ERR`).
pub const PAM_BINARY_PROMPT: c_int = 7;

// Limits (`_pam_types.h`).

/// The maximum number of messages in one conversation call.
pub const PAM_MAX_NUM_MSG: c_int = 32;
/// The maximum size of a message, including its terminating NUL.
pub const PAM_MAX_MSG_SIZE: usize = 512;
/// The maximum size of a response, including its terminating NUL.
pub const PAM_MAX_RESP_SIZE: usize = 512;

/// `struct pam_message`. Linux-PAM passes the conversation function an array
/// of pointers to these (`msg[i]`), which is how this crate reads it.
#[repr(C)]
#[derive(Debug)]
pub struct PamMessage {
    /// One of the `PAM_*` message styles.
    pub msg_style: c_int,
    /// The message, NUL-terminated.
    pub msg: *const c_char,
}

/// `struct pam_response`. The conversation function allocates the array
/// and every `resp` with `malloc`; libpam frees them.
#[repr(C)]
#[derive(Debug)]
pub struct PamResponse {
    /// The answer, NUL-terminated and `malloc`ed, or null.
    pub resp: *mut c_char,
    /// Unused; must be zero.
    pub resp_retcode: c_int,
}

/// The conversation function of `struct pam_conv`.
pub type ConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

/// `struct pam_conv`.
#[repr(C)]
#[derive(Debug)]
pub struct PamConv {
    /// The conversation function.
    pub conv: Option<ConvFn>,
    /// Passed back to `conv` unchanged.
    pub appdata_ptr: *mut c_void,
}

/// The opaque `pam_handle_t`.
#[repr(C)]
pub struct PamHandle {
    _private: [u8; 0],
}

/// `int pam_start(const char *service_name, const char *user, const struct pam_conv *pam_conversation, pam_handle_t **pamh)`.
pub type PamStartFn = unsafe extern "C" fn(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const PamConv,
    pamh: *mut *mut PamHandle,
) -> c_int;

/// `int pam_start_confdir(const char *service_name, const char *user, const struct pam_conv *pam_conversation, const char *confdir, pam_handle_t **pamh)`
/// (Linux-PAM 1.4 and later; optional).
pub type PamStartConfdirFn = unsafe extern "C" fn(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const PamConv,
    confdir: *const c_char,
    pamh: *mut *mut PamHandle,
) -> c_int;

/// `int pam_authenticate(pam_handle_t *pamh, int flags)`, also the shape of
/// `pam_acct_mgmt` and `pam_setcred`.
pub type PamFlagsFn = unsafe extern "C" fn(pamh: *mut PamHandle, flags: c_int) -> c_int;

/// `int pam_end(pam_handle_t *pamh, int pam_status)`.
pub type PamEndFn = unsafe extern "C" fn(pamh: *mut PamHandle, pam_status: c_int) -> c_int;

/// `const char *pam_strerror(pam_handle_t *pamh, int errnum)`.
pub type PamStrerrorFn = unsafe extern "C" fn(pamh: *mut PamHandle, errnum: c_int) -> *const c_char;

/// `int pam_get_item(const pam_handle_t *pamh, int item_type, const void **item)`.
pub type PamGetItemFn = unsafe extern "C" fn(
    pamh: *const PamHandle,
    item_type: c_int,
    item: *mut *const c_void,
) -> c_int;

/// `int pam_set_item(pam_handle_t *pamh, int item_type, const void *item)`.
pub type PamSetItemFn =
    unsafe extern "C" fn(pamh: *mut PamHandle, item_type: c_int, item: *const c_void) -> c_int;
