// HyperTK, no upstream counterpart.
//! Slack in the static TLS block of every HyperTK program, for Vulkan
//! drivers that are `dlopen`ed with initial-exec thread-local storage.
//!
//! The Vulkan loader opens the installable client drivers at run time.
//! A driver built with the initial-exec TLS model (`DF_STATIC_TLS`, as the
//! proprietary NVIDIA driver's `libnvidia-tls` is) needs its thread-local
//! block at a fixed offset below the thread pointer, inside the static TLS
//! area that was laid out when each thread started. A C library grants
//! such late arrivals a reserve ("static TLS surplus") next to the
//! program's own TLS. The reserve is only usable when the thread's TLS
//! allocation really contains it: a libc that sizes the main thread's
//! allocation without the reserve, or whose reserve is smaller than the
//! area it hands out, lets the driver's block hang over the lower end of
//! the allocation. The driver then writes its thread-local variables
//! (pointers, mostly) into whatever precedes the allocation in memory: a
//! neighbouring heap block (observed as a garbage `last_error` of the
//! Wayland connection, "No error information (os error <pointer bits>)"),
//! or the C library's own globals (observed as a crash in `dladdr` called
//! by the driver). Such a defect was measured in the musl variant that
//! Chimera Linux ships for the NVIDIA driver (`musl-nvidia`, patch
//! `091-nvidia-ldso-tls-prealloc`): a 128-byte reserve that the start-up
//! layout omits whenever the program itself has TLS, which a Rust program
//! always has.
//!
//! The workaround costs nothing at run time and works with every libc:
//! one thread-local of alignment 128 raises the alignment of the program's
//! `PT_TLS` segment to 128. musl (like glibc) pads a thread's TLS
//! allocation with `2 * align` bytes and rounds it to the alignment, so a
//! gap of more than 128 bytes lies between the dynamic thread vector at
//! the start of the allocation and the program's TLS block, exactly where
//! a misplaced reserve of up to 128 bytes lands. The driver's block then
//! sits in padding that nothing else uses. Every program linking this
//! crate carries the slack; [`reserve`] keeps the thread-local alive in
//! the link and is called before the loader is opened.
//!
//! The regression test `tests/static_tls.rs` checks the `PT_TLS`
//! alignment of its own executable.

use std::cell::Cell;

/// The alignment the program's TLS segment is raised to: at least the
/// reserve a C library may hand to a late initial-exec module (128 bytes
/// in the musl variant described above).
pub const TLS_SEGMENT_ALIGNMENT: usize = 128;

/// One aligned thread-local: its alignment, not its size, is what matters.
#[repr(align(128))]
#[derive(Clone, Copy)]
struct Slack(u8);

thread_local! {
    static SLACK: Cell<Slack> = const { Cell::new(Slack(0)) };
}

/// Touches the aligned thread-local so that the linker keeps it (and with
/// it the alignment of the TLS segment). `Context::new` calls it before
/// the Vulkan loader, and so the drivers, are opened; a program that opens
/// such a driver by other means calls it itself, anywhere before that.
pub fn reserve() {
    SLACK.with(|slack| {
        let value = std::hint::black_box(slack.get().0);
        slack.set(Slack(value));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_is_aligned_to_the_reserve() {
        assert_eq!(std::mem::align_of::<Slack>(), TLS_SEGMENT_ALIGNMENT);
        reserve();
        SLACK.with(|slack| {
            let address = slack as *const Cell<Slack> as usize;
            assert_eq!(address % TLS_SEGMENT_ALIGNMENT, 0);
        });
    }
}
