//! HyperTK, no upstream counterpart: the fake host's Vulkan driver selection
//! (docs/EMBEDDED.md, section 3.5), over `hyperwm_vulkan::testing`.
//!
//! Lavapipe by default; the real GPU with `HYPERTK_TEST_REAL_GPU=1` or
//! `HYPERWM_TEST_REAL_GPU=1`. A `harness = false` test calls
//! [`select_driver`] first in `main`, while the process has one thread. A
//! child process that its parent started with lavapipe chosen in the
//! environment (`VK_DRIVER_FILES` and `VK_LOADER_LAYERS_DISABLE`, as
//! `hyperwm_vulkan::testing::use_lavapipe` sets them) needs no call: the
//! fake host recognises the environment when it creates its device
//! ([`ensure_driver`]) and changes nothing in it.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use hyperwm_vulkan::testing::{self as vk_testing, DriverPolicy};

/// The variable HyperTK's tests read to use the real GPU (value `1`).
pub const REAL_GPU_VARIABLE: &str = "HYPERTK_TEST_REAL_GPU";

/// Serialises the tests of one process that run fake hosts with a device:
/// a test holds the guard for its whole run, so no two of them create, use
/// or destroy their Vulkan devices at the same time.
///
/// NVIDIA's driver can livelock when several threads of one process create
/// and destroy Vulkan instances and devices at once: with the real GPU,
/// parallel tests of the standard harness hung with one thread spinning in
/// the driver and another waiting on the driver's lock. A compositor has one
/// device for its whole life, so only tests meet this. `harness = false`
/// tests that run their cases one after another do not need the guard.
pub fn one_device_at_a_time() -> MutexGuard<'static, ()> {
    static DEVICES: Mutex<()> = Mutex::new(());
    // A test that failed while holding the guard leaves nothing to repair.
    DEVICES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which driver the process uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// Mesa's lavapipe, the only driver the loader sees.
    Lavapipe,
    /// The machine's GPU (the system loader with every driver).
    RealGpu,
    /// Lavapipe is not installed and the real GPU was not asked for: tests
    /// that need a device skip.
    Missing,
}

/// Whether the real GPU was asked for (`HYPERTK_TEST_REAL_GPU=1` or
/// `HYPERWM_TEST_REAL_GPU=1`).
pub fn real_gpu_requested() -> bool {
    std::env::var_os(REAL_GPU_VARIABLE).is_some_and(|v| v == "1") || vk_testing::real_gpu_allowed()
}

/// Selects the driver: the real GPU when [`real_gpu_requested`] (with the
/// driver caches moved below `cache_dir`, when given), lavapipe otherwise.
///
/// # Safety
///
/// Changes the environment: call it from `main` of a `harness = false` test
/// before any other thread exists.
pub unsafe fn select_driver(cache_dir: Option<&Path>) -> Driver {
    if real_gpu_requested() {
        if let Some(dir) = cache_dir {
            // SAFETY: the caller guarantees a single thread.
            unsafe { vk_testing::isolate_caches(dir) };
        }
        vk_testing::set_driver_policy(DriverPolicy::System);
        return Driver::RealGpu;
    }
    // SAFETY: the caller guarantees a single thread.
    if unsafe { vk_testing::use_lavapipe() } {
        Driver::Lavapipe
    } else {
        Driver::Missing
    }
}

/// The driver the process can use now, without changing the environment:
/// `Err` with the reason when none was selected.
///
/// - after [`select_driver`] (or `use_lavapipe`): what it chose;
/// - in a process whose environment already selects lavapipe: lavapipe
///   (the policy becomes `LavapipeOnly`, which changes no variable);
/// - with the real GPU asked for: the real GPU;
/// - otherwise an error, so that a test never loads a hardware driver by
///   accident.
pub fn ensure_driver() -> Result<Driver, String> {
    match vk_testing::driver_policy() {
        DriverPolicy::LavapipeOnly => Ok(Driver::Lavapipe),
        DriverPolicy::Forbidden => Err("lavapipe not installed".into()),
        _ if real_gpu_requested() => Ok(Driver::RealGpu),
        _ if vk_testing::environment_selects_lavapipe() => {
            vk_testing::set_driver_policy(DriverPolicy::LavapipeOnly);
            Ok(Driver::Lavapipe)
        }
        _ => Err(
            "no test driver selected (call hypertk_fake_host::testing::select_driver first in main, \
             or start the process with lavapipe chosen in its environment)"
                .into(),
        ),
    }
}

/// For a case that needs a device: `true` when a driver is usable;
/// otherwise prints `skipped: <reason>` and returns `false` (the case
/// returns and passes).
pub fn device_or_skip() -> bool {
    match ensure_driver() {
        Ok(_) => true,
        Err(reason) => {
            vk_testing::skip(&reason);
            false
        }
    }
}
