//! HyperTK, no upstream counterpart: libpam opened at run time. Owner:
//! svc-pam.
//!
//! `dlopen(path, RTLD_NOW | RTLD_LOCAL)` through `libc` (both libcs have
//! it), then `dlsym` of the required symbols `pam_start`,
//! `pam_authenticate`, `pam_acct_mgmt`, `pam_setcred`, `pam_end`,
//! `pam_strerror`, `pam_get_item`, `pam_set_item` and the optional
//! `pam_start_confdir`. A missing required symbol is
//! [`Error::Library`] naming it. The handle is never closed: the library
//! stays loaded for the life of the process (`dlclose` is never relied
//! on), so opening the same path twice returns a second `Library` on the
//! same loaded object.

use std::ffi::{CStr, CString, c_void};
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::abi;
use crate::error::Error;

/// libpam, opened. Cheap to clone; `Send + Sync` (the function pointers
/// are plain data and libpam's functions are safe to call from any thread
/// for distinct handles).
#[derive(Clone)]
pub struct Library {
    inner: Arc<Symbols>,
}

/// The resolved functions.
pub(crate) struct Symbols {
    pub(crate) path: PathBuf,
    pub(crate) start: abi::PamStartFn,
    pub(crate) start_confdir: Option<abi::PamStartConfdirFn>,
    pub(crate) authenticate: abi::PamFlagsFn,
    pub(crate) acct_mgmt: abi::PamFlagsFn,
    pub(crate) setcred: abi::PamFlagsFn,
    pub(crate) end: abi::PamEndFn,
    pub(crate) strerror: abi::PamStrerrorFn,
    pub(crate) get_item: abi::PamGetItemFn,
    pub(crate) set_item: abi::PamSetItemFn,
}

impl fmt::Debug for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Library")
            .field("path", &self.inner.path)
            .field("config_directory", &self.inner.start_confdir.is_some())
            .finish_non_exhaustive()
    }
}

impl Library {
    /// The soname of Linux-PAM's library, what [`Library::open_system`]
    /// opens (found by the dynamic loader's search path).
    pub const SONAME: &'static str = "libpam.so.0";

    /// Opens the system's libpam ([`Library::SONAME`]).
    pub fn open_system() -> Result<Library, Error> {
        Library::open(Path::new(Library::SONAME))
    }

    /// Opens the library at `path` (a file name without a slash is looked
    /// up by the dynamic loader, as `dlopen` does). The tests pass the
    /// fake libpam's absolute path.
    pub fn open(path: &Path) -> Result<Library, Error> {
        let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            Error::Library(format!("{}: the path contains a NUL byte", path.display()))
        })?;
        // SAFETY: `name` is a valid NUL-terminated string. `dlopen` runs the
        // library's constructors; libpam's (and the fake's) are harmless.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(Error::Library(
                last_dl_error().unwrap_or_else(|| format!("{}: dlopen failed", path.display())),
            ));
        }
        // The handle is never closed: the function pointers below stay valid
        // for the life of the process.
        let required = |symbol: &CStr| -> Result<*mut c_void, Error> {
            lookup(handle, symbol).ok_or_else(|| {
                Error::Library(format!(
                    "{}: the symbol {} is missing",
                    path.display(),
                    symbol.to_string_lossy()
                ))
            })
        };
        // SAFETY (every transmute below): each symbol is the libpam function
        // of that name, whose C signature `crate::abi` restates as the
        // function pointer type it is turned into; a data pointer returned by
        // `dlsym` for a function has the size and meaning of a function
        // pointer on every platform with `dlsym`.
        let symbols = unsafe {
            Symbols {
                path: path.to_path_buf(),
                start: std::mem::transmute::<*mut c_void, abi::PamStartFn>(required(c"pam_start")?),
                start_confdir: lookup(handle, c"pam_start_confdir").map(|symbol| {
                    std::mem::transmute::<*mut c_void, abi::PamStartConfdirFn>(symbol)
                }),
                authenticate: std::mem::transmute::<*mut c_void, abi::PamFlagsFn>(required(
                    c"pam_authenticate",
                )?),
                acct_mgmt: std::mem::transmute::<*mut c_void, abi::PamFlagsFn>(required(
                    c"pam_acct_mgmt",
                )?),
                setcred: std::mem::transmute::<*mut c_void, abi::PamFlagsFn>(required(
                    c"pam_setcred",
                )?),
                end: std::mem::transmute::<*mut c_void, abi::PamEndFn>(required(c"pam_end")?),
                strerror: std::mem::transmute::<*mut c_void, abi::PamStrerrorFn>(required(
                    c"pam_strerror",
                )?),
                get_item: std::mem::transmute::<*mut c_void, abi::PamGetItemFn>(required(
                    c"pam_get_item",
                )?),
                set_item: std::mem::transmute::<*mut c_void, abi::PamSetItemFn>(required(
                    c"pam_set_item",
                )?),
            }
        };
        log::debug!(
            "opened {} (pam_start_confdir: {})",
            path.display(),
            symbols.start_confdir.is_some()
        );
        Ok(Library {
            inner: Arc::new(symbols),
        })
    }

    /// What was passed to [`Library::open`].
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Whether the library has `pam_start_confdir` (Linux-PAM 1.4 and
    /// later), which [`Request::config_directory`](crate::Request::config_directory)
    /// needs.
    pub fn supports_config_directory(&self) -> bool {
        self.inner.start_confdir.is_some()
    }

    /// The resolved functions, for the conversation's worker.
    pub(crate) fn symbols(&self) -> &Arc<Symbols> {
        &self.inner
    }
}

/// `dlsym(handle, symbol)`, `None` when the symbol is missing (or null).
fn lookup(handle: *mut c_void, symbol: &CStr) -> Option<*mut c_void> {
    // Clear a pending error so that a later `dlerror` describes this lookup.
    let _ = last_dl_error();
    // SAFETY: `handle` came from a successful `dlopen` and is never closed;
    // `symbol` is NUL-terminated.
    let address = unsafe { libc::dlsym(handle, symbol.as_ptr()) };
    (!address.is_null()).then_some(address)
}

/// `dlerror()`'s text (thread-local in both libcs), clearing it.
fn last_dl_error() -> Option<String> {
    // SAFETY: `dlerror` returns null or a NUL-terminated string that stays
    // valid until the next `dl*` call on this thread; it is copied at once.
    unsafe {
        let text = libc::dlerror();
        (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
    }
}
