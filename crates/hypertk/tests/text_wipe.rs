//! HyperTK, no upstream counterpart: a text field's edit buffer overwrites every copy of its text before the
//! memory is given back (the field may hold a password).
//!
//! The buffer's source file is included whole (it is crate-private) and run under an allocator that looks at
//! every block freed, or moved by a reallocation, on the thread that is watching: a block that still holds the
//! watched text is a copy that was not overwritten. The text comes from `&'static str`s, so the only heap
//! copies are the ones the buffer makes.

#![allow(
    dead_code,
    reason = "the included module's items are used by its own tests and the field"
)]

#[path = "../src/text_input/buffer.rs"]
mod buffer;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use buffer::{EditBuffer, EditKind, wipe_string};

struct Watching;

thread_local! {
    /// The text the current thread watches for (empty: nothing).
    static NEEDLE: Cell<&'static [u8]> = const { Cell::new(b"") };
    /// How many blocks held it when they were freed or moved.
    static LEAKED: Cell<usize> = const { Cell::new(0) };
}

/// Whether the `size` bytes at `block` hold the watched text.
///
/// # Safety
///
/// `block` is the start of a live allocation of `size` bytes.
unsafe fn holds_needle(block: *const u8, size: usize) -> bool {
    let needle = NEEDLE.with(Cell::get);
    if needle.is_empty() || size < needle.len() {
        return false;
    }
    (0..=size - needle.len()).any(|start| {
        needle.iter().enumerate().all(|(offset, &byte)| {
            // SAFETY: `start + offset < size`. The block may be partly
            // uninitialised (spare capacity); a volatile read of a byte is
            // all this check needs.
            unsafe { block.add(start + offset).read_volatile() == byte }
        })
    })
}

fn note_leak() {
    LEAKED.with(|leaked| leaked.set(leaked.get() + 1));
}

// SAFETY: every method forwards to `System`, after looking at the block.
unsafe impl GlobalAlloc for Watching {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` is a live block of `layout.size()` bytes (the caller's contract).
        if unsafe { holds_needle(ptr, layout.size()) } {
            note_leak();
        }
        // SAFETY: forwarded unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` is a live block of `layout.size()` bytes (the caller's contract).
        let held = unsafe { holds_needle(ptr, layout.size()) };
        // SAFETY: forwarded unchanged.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        // A block grown in place keeps the text where it is; a moved one leaves the old copy behind.
        if held && moved != ptr {
            note_leak();
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Watching = Watching;

/// How many blocks holding `needle` were freed or moved while `work` ran on this thread.
fn leaks(needle: &'static str, work: impl FnOnce()) -> usize {
    LEAKED.with(|leaked| leaked.set(0));
    NEEDLE.with(|watched| watched.set(needle.as_bytes()));
    work();
    NEEDLE.with(|watched| watched.set(b""));
    LEAKED.with(Cell::get)
}

const SECRET: &str = "pw-SECRET-pw";

fn ms(value: u64) -> Option<Duration> {
    Some(Duration::from_millis(value))
}

/// The harness itself: it sees a copy that is freed as it is, and not one that was overwritten first.
#[test]
fn the_allocator_sees_a_copy_freed_as_it_is() {
    let forgotten = leaks(SECRET, || {
        let copy = std::hint::black_box(String::from(SECRET));
        drop(copy);
    });
    assert_eq!(forgotten, 1);
    let wiped = leaks(SECRET, || {
        let mut copy = std::hint::black_box(String::from(SECRET));
        wipe_string(&mut copy);
        drop(copy);
    });
    assert_eq!(wiped, 0);
    // A copy that a growing `Vec` leaves behind.
    let moved = leaks(SECRET, || {
        let mut bytes = Vec::with_capacity(SECRET.len());
        bytes.extend_from_slice(SECRET.as_bytes());
        let bytes = std::hint::black_box(bytes);
        let mut bytes = bytes;
        bytes.reserve(4096);
        buffer::wipe_bytes(&mut bytes);
    });
    assert_eq!(
        moved, 1,
        "the old allocation was moved without being overwritten"
    );
}

#[test]
fn editing_leaves_no_copy_of_the_text_behind() {
    let forgotten = leaks("SECRET", || {
        let mut buffer = EditBuffer::single_line();
        buffer.max_length = Some(40);
        // Typing (merged steps), a space (a closed step), a paste with a line break and a cut-off tail.
        assert!(buffer.replace_selection("pw-SEC", EditKind::Typing, ms(0)));
        assert!(buffer.replace_selection("RET-pw", EditKind::Typing, ms(10)));
        assert!(buffer.replace_selection(" more", EditKind::Typing, ms(20)));
        assert!(buffer.replace_selection("\nSECRET", EditKind::Other, None));
        assert!(buffer.insert(0, "SECRET:"));
        assert!(buffer.remove(0, 3, EditKind::Other, None));
        buffer.move_to(4, false);
        assert!(buffer.delete_backward(false, ms(100)));
        assert!(buffer.delete_forward(true, ms(2000)));
        buffer.select_all();
        assert!(buffer.replace_selection("again SECRET", EditKind::Other, None));
        // History: undo, redo, undo again.
        assert!(buffer.undo());
        assert!(buffer.redo());
        assert!(buffer.undo());
        // Programmatic text.
        buffer.set_text("fresh SECRET");
        assert!(buffer.replace_selection("!", EditKind::Typing, ms(0)));
        // A paste cut short by the length limit: the tail that is left out holds the text.
        buffer.max_length = Some(14);
        assert!(buffer.replace_selection("?-SECRET-?", EditKind::Other, None));
        // The buffer goes away holding the text.
        drop(buffer);
    });
    assert_eq!(
        forgotten, 0,
        "blocks freed or moved with the text still in them"
    );
}

#[test]
fn taking_the_text_leaves_no_copy_behind() {
    let forgotten = leaks("SECRET", || {
        let mut buffer = EditBuffer::single_line();
        assert!(buffer.replace_selection("pw-SEC", EditKind::Typing, ms(0)));
        assert!(buffer.replace_selection("RET-pw", EditKind::Typing, ms(5000)));
        assert!(buffer.insert(0, "x"));
        assert!(buffer.can_undo());
        let mut taken = buffer.take_text();
        assert_eq!(taken.len(), 13);
        assert!(!buffer.can_undo() && buffer.text().is_empty());
        // What the caller does with it: it is overwritten when its holder lets go.
        wipe_string(&mut taken);
        drop(taken);
        drop(buffer);
    });
    assert_eq!(
        forgotten, 0,
        "blocks freed or moved with the text still in them"
    );
}
