//! HyperTK, no upstream counterpart: Vulkan in tests (Mesa's lavapipe for
//! deterministic results).

use std::path::{Path, PathBuf};

/// The lavapipe ICD file: `$HYPERTK_TEST_VK_ICD`, else the first
/// `lvp_icd*.json` in `/usr/share/vulkan/icd.d`, `/usr/local/share/vulkan/icd.d`
/// or `/etc/vulkan/icd.d`.
pub fn lavapipe_icd() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("HYPERTK_TEST_VK_ICD").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    for dir in [
        "/usr/share/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
    ] {
        let Ok(entries) = std::fs::read_dir(Path::new(dir)) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("lvp_icd") && n.ends_with(".json"))
            })
            .collect();
        found.sort();
        if let Some(first) = found.into_iter().next() {
            return Some(first);
        }
    }
    None
}

/// Points the Vulkan loader of this process at lavapipe:
/// `VK_DRIVER_FILES=<lavapipe_icd()>` and `VK_LOADER_LAYERS_DISABLE=~implicit~`.
/// Returns `false` (and changes nothing) when lavapipe is not installed;
/// tests then print that they are skipped and pass.
///
/// # Safety
///
/// Changes the environment: call it from `main` of a `harness = false` test
/// before any other thread exists.
pub unsafe fn use_lavapipe() -> bool {
    let Some(icd) = lavapipe_icd() else {
        return false;
    };
    // SAFETY: the caller guarantees that no other thread exists.
    unsafe {
        std::env::set_var("VK_DRIVER_FILES", &icd);
        std::env::set_var("VK_LOADER_LAYERS_DISABLE", "~implicit~");
    }
    true
}
