// HyperTK, no upstream counterpart.
//! Driver selection for the GPU tests of HyperTK's crates (docs/EMBEDDED.md
//! section 3.5), over `hyperwm_vulkan::testing`.
//!
//! A GPU test runs on Mesa's lavapipe unless `HYPERTK_TEST_REAL_GPU=1` (or
//! `HYPERWM_TEST_REAL_GPU=1`, or the older `HYPERTK_TEST_DEVICE=native`)
//! asks for the real GPU. Lavapipe is selected through environment
//! variables, so [`select_driver`] runs first in `main` of a
//! `harness = false` test, while the process has one thread; cases then
//! call [`device_or_skip`] (or create their context with [`context`]) and
//! return early, passing, when lavapipe is not installed. `HYPERTK_TEST_VK_ICD`
//! (or `HYPERWM_TEST_VK_ICD`) names another lavapipe ICD file.
//!
//! ```no_run
//! use hypertk_render::testing;
//!
//! fn draws_something() {
//!     let Some(ctx) = testing::context("example test") else {
//!         return;
//!     };
//!     // ... render with `ctx` ...
//!     # drop(ctx);
//! }
//!
//! fn main() {
//!     // SAFETY: first statement of main, no other thread exists yet.
//!     unsafe { testing::select_driver() };
//!     testing::run_cases(&[("draws_something", &draws_something)]);
//! }
//! ```

use std::ffi::OsString;
use std::sync::atomic::{AtomicU8, Ordering};

use hyperwm_vulkan::testing::{self as vk_testing, DriverPolicy};
use hyperwm_vulkan::{Context, ContextOptions};

pub use hyperwm_vulkan::testing::{run_cases, skip};

/// The variable that selects the real GPU (value `1`).
pub const REAL_GPU_VARIABLE: &str = "HYPERTK_TEST_REAL_GPU";

/// The variable that names the lavapipe ICD file to use.
pub const ICD_OVERRIDE_VARIABLE: &str = "HYPERTK_TEST_VK_ICD";

/// The driver [`select_driver`] chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// The loader's own choice (the real GPU).
    RealGpu,
    /// Mesa's lavapipe, alone.
    Lavapipe,
    /// Lavapipe was asked for and is not installed: GPU cases skip.
    Missing,
}

const NOT_SELECTED: u8 = 0;

static SELECTED: AtomicU8 = AtomicU8::new(NOT_SELECTED);

impl Driver {
    const fn to_raw(self) -> u8 {
        match self {
            Driver::RealGpu => 1,
            Driver::Lavapipe => 2,
            Driver::Missing => 3,
        }
    }

    fn from_raw(raw: u8) -> Option<Driver> {
        match raw {
            1 => Some(Driver::RealGpu),
            2 => Some(Driver::Lavapipe),
            3 => Some(Driver::Missing),
            _ => None,
        }
    }
}

fn is_one(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| value == "1")
}

/// Whether the environment asks for the real GPU: `HYPERTK_TEST_REAL_GPU=1`,
/// `HYPERWM_TEST_REAL_GPU=1` or `HYPERTK_TEST_DEVICE=native`.
pub fn real_gpu_requested() -> bool {
    is_one(REAL_GPU_VARIABLE)
        || is_one(vk_testing::REAL_GPU_VARIABLE)
        || std::env::var_os("HYPERTK_TEST_DEVICE").is_some_and(|value| value == "native")
}

/// The lavapipe ICD file: `$HYPERTK_TEST_VK_ICD` when it names a file, else
/// what `hyperwm_vulkan::testing::lavapipe_icd` finds (`$HYPERWM_TEST_VK_ICD`
/// or the system's `lvp_icd*.json`).
pub fn lavapipe_icd() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os(ICD_OVERRIDE_VARIABLE).map(std::path::PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    vk_testing::lavapipe_icd()
}

/// Chooses the driver of this process: the real GPU when
/// [`real_gpu_requested`], otherwise lavapipe alone (the loader sees no
/// other driver and no implicit layer). Returns the choice;
/// [`Driver::Missing`] when lavapipe is not installed, after which
/// [`device_or_skip`] skips every case.
///
/// # Safety
///
/// Changes the environment: call it first in `main` of a `harness = false`
/// test, before any other thread exists.
pub unsafe fn select_driver() -> Driver {
    let driver = if real_gpu_requested() {
        vk_testing::set_driver_policy(DriverPolicy::System);
        Driver::RealGpu
    } else {
        if let Some(icd) = std::env::var_os(ICD_OVERRIDE_VARIABLE)
            && std::path::Path::new(&icd).is_file()
        {
            // SAFETY: the caller guarantees that no other thread exists.
            unsafe { std::env::set_var(vk_testing::ICD_OVERRIDE_VARIABLE, icd) };
        }
        // SAFETY: as above.
        if unsafe { vk_testing::use_lavapipe() } {
            Driver::Lavapipe
        } else {
            Driver::Missing
        }
    };
    SELECTED.store(driver.to_raw(), Ordering::SeqCst);
    driver
}

/// The driver [`select_driver`] chose, `None` before it ran.
pub fn selected_driver() -> Option<Driver> {
    Driver::from_raw(SELECTED.load(Ordering::SeqCst))
}

/// For a GPU case: `true` when a device may be created; otherwise prints
/// `skipped: lavapipe not installed` and returns `false` (the case returns
/// and passes).
///
/// # Panics
///
/// When [`select_driver`] has not run (the test would reach whatever driver
/// the loader picks).
pub fn device_or_skip() -> bool {
    match selected_driver() {
        Some(Driver::RealGpu | Driver::Lavapipe) => true,
        Some(Driver::Missing) => {
            skip("lavapipe not installed");
            false
        }
        None => panic!("hypertk_render::testing::select_driver must run first in main"),
    }
}

/// The options of a test context: software devices allowed, as lavapipe is
/// one.
pub fn context_options(application_name: &str) -> ContextOptions {
    ContextOptions {
        application_name: application_name.to_owned(),
        allow_software: true,
        ..ContextOptions::default()
    }
}

/// A context on the selected driver, or `None` after printing why the case
/// is skipped ([`device_or_skip`], or no device at all).
pub fn context(application_name: &str) -> Option<Context> {
    if !device_or_skip() {
        return None;
    }
    match Context::new(&context_options(application_name)) {
        Ok(ctx) => Some(ctx),
        Err(e) => {
            skip(&format!("no Vulkan device ({e})"));
            None
        }
    }
}

/// The environment of a child process that runs on lavapipe alone
/// ([`lavapipe_child_environment`]).
#[derive(Clone, Debug)]
pub struct ChildEnvironment {
    /// Variables to set.
    pub set: Vec<(&'static str, OsString)>,
    /// Variables to remove (they would add drivers or layers).
    pub remove: Vec<&'static str>,
}

/// The environment a child process needs to run on lavapipe alone (what
/// [`select_driver`] sets in this process); `None` when lavapipe is not
/// installed.
pub fn lavapipe_child_environment() -> Option<ChildEnvironment> {
    let icd = lavapipe_icd()?;
    let set = vec![
        ("VK_DRIVER_FILES", icd.clone().into_os_string()),
        ("VK_ICD_FILENAMES", icd.into_os_string()),
        (
            "VK_LOADER_LAYERS_DISABLE",
            OsString::from(vk_testing::DISABLE_IMPLICIT_LAYERS),
        ),
    ];
    let remove = vec![
        "VK_ADD_DRIVER_FILES",
        "VK_LOADER_DRIVERS_SELECT",
        "VK_LOADER_DRIVERS_DISABLE",
        "VK_INSTANCE_LAYERS",
        "VK_LOADER_LAYERS_ENABLE",
        "VK_LOADER_LAYERS_ALLOW",
        "VK_ADD_IMPLICIT_LAYER_PATH",
    ];
    Some(ChildEnvironment { set, remove })
}
