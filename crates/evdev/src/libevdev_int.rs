// Ported from libevdev 1.13.7 (MIT):
//   libevdev/libevdev-int.h (the event queue, the sync state machine and the
//   MT constants) and libevdev/libevdev-util.h (bit helpers)
// See LICENSES/libevdev-MIT.txt.
//
// PORT: the queue members of `struct libevdev` (queue, queue_size, queue_next) form `EventQueue`; queue_nsync stays in `Evdev`.
// PORT: queue functions are methods of `EventQueue`; 0/1 status returns become `Option`/`bool`, -ENOMEM becomes `Err(Errno::NOMEM)`.
// PORT: bit arrays are `u64` words instead of `unsigned long`; the bit layout seen by the kernel is converted in uapi.rs.

use rustix::io::Errno;

use crate::event_codes::{ABS_MT_SLOT, ABS_MT_TOOL_Y};
use crate::libevdev::InputEvent;

/// Longest name libevdev reads from the kernel.
pub const MAX_NAME: usize = 256;
/// First per-slot axis libevdev tracks (`ABS_MT_SLOT`).
pub const ABS_MT_MIN: u16 = ABS_MT_SLOT;
/// Last per-slot axis libevdev tracks (`ABS_MT_TOOL_Y`).
pub const ABS_MT_MAX: u16 = ABS_MT_TOOL_Y;
/// Number of per-slot axes libevdev tracks.
pub const ABS_MT_CNT: usize = (ABS_MT_MAX - ABS_MT_MIN + 1) as usize;

/// Sync state machine:
/// default state: SYNC_NONE
///
/// SYNC_NONE → SYN_DROPPED or forced sync → SYNC_NEEDED
/// SYNC_NEEDED → libevdev_next_event(LIBEVDEV_READ_FLAG_SYNC) → SYNC_IN_PROGRESS
/// SYNC_NEEDED → libevdev_next_event(LIBEVDEV_READ_FLAG_SYNC_NONE) → SYNC_NONE
/// SYNC_IN_PROGRESS → libevdev_next_event(LIBEVDEV_READ_FLAG_SYNC_NONE) → SYNC_NONE
/// SYNC_IN_PROGRESS → no sync events left → SYNC_NONE
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncState {
    None,
    Needed,
    InProgress,
}

/// The event queue of `struct libevdev`.
#[derive(Clone, Debug, Default)]
pub struct EventQueue {
    queue: Vec<InputEvent>,
    /// size of queue in elements
    queue_size: usize,
    /// next event index
    queue_next: usize,
}

impl EventQueue {
    /// The storage, for checking which element a returned reference is.
    pub fn queue(&self) -> &[InputEvent] {
        &self.queue
    }

    /// A pointer to the next element in the queue, or `None` if the queue
    /// is full.
    pub fn queue_push(&mut self) -> Option<&mut InputEvent> {
        if self.queue_next >= self.queue_size {
            return None;
        }

        let i = self.queue_next;
        self.queue_next += 1;
        Some(&mut self.queue[i])
    }

    /// Appends an event with the given time, as `queue_push_event` with
    /// `init_event`; false if the queue is full.
    pub fn queue_push_event(
        &mut self,
        time: (i64, i64),
        type_: u16,
        code: u16,
        value: i32,
    ) -> bool {
        let ev = self.queue_push();

        if let Some(ev) = ev {
            *ev = InputEvent::new(time.0, time.1, type_, code, value);
            true
        } else {
            false
        }
    }

    /// Removes and returns the last element in the queue, `None` if the
    /// queue is empty.
    pub fn queue_pop(&mut self) -> Option<InputEvent> {
        if self.queue_next == 0 {
            return None;
        }

        self.queue_next -= 1;
        Some(self.queue[self.queue_next])
    }

    /// The element at `idx`, `None` if the queue is empty or `idx` is past
    /// the next free element.
    pub fn queue_peek(&self, idx: usize) -> Option<InputEvent> {
        if self.queue_next == 0 || idx > self.queue_next {
            return None;
        }
        Some(self.queue[idx])
    }

    /// Shifts the first `n` elements into `ev` (if given) and returns the
    /// number of elements shifted. `ev` must be large enough to store them.
    pub fn queue_shift_multiple(&mut self, n: usize, ev: Option<&mut [InputEvent]>) -> usize {
        if self.queue_next == 0 {
            return 0;
        }

        let mut remaining = self.queue_next;
        let n = n.min(remaining);
        remaining -= n;

        if let Some(ev) = ev {
            ev[..n].copy_from_slice(&self.queue[..n]);
        }

        self.queue.copy_within(n..n + remaining, 0);

        self.queue_next = remaining;
        n
    }

    /// Removes and returns the first element in the queue, shifting
    /// everything else forward by one; `None` if the queue is empty.
    pub fn queue_shift(&mut self) -> Option<InputEvent> {
        let mut ev = [InputEvent::default()];
        if self.queue_shift_multiple(1, Some(&mut ev)) == 1 {
            Some(ev[0])
        } else {
            None
        }
    }

    /// Allocates room for `size` events.
    pub fn queue_alloc(&mut self, size: usize) -> Result<(), Errno> {
        if size == 0 {
            return Err(Errno::NOMEM);
        }

        self.queue = vec![InputEvent::default(); size];

        self.queue_size = size;
        self.queue_next = 0;
        Ok(())
    }

    /// Frees the storage.
    pub fn queue_free(&mut self) {
        self.queue = Vec::new();
        self.queue_size = 0;
        self.queue_next = 0;
    }

    /// The number of queued events.
    pub fn queue_num_elements(&self) -> usize {
        self.queue_next
    }

    /// The capacity in events.
    pub fn queue_size(&self) -> usize {
        self.queue_size
    }

    /// The number of free elements.
    pub fn queue_num_free_elements(&self) -> usize {
        if self.queue_size == 0 {
            return 0;
        }

        self.queue_size - self.queue_next
    }

    /// The next free element (not counted as queued), `None` if the queue
    /// is full.
    pub fn queue_next_element(&mut self) -> Option<&mut InputEvent> {
        if self.queue_next == self.queue_size {
            return None;
        }

        Some(&mut self.queue[self.queue_next])
    }

    /// The free elements, for reading into them (`queue_next_element` with
    /// a length).
    pub(crate) fn queue_free_elements_mut(&mut self) -> &mut [InputEvent] {
        let next = self.queue_next;
        &mut self.queue[next..]
    }

    /// Sets the number of queued events; false if `nelem` exceeds the
    /// capacity.
    pub fn queue_set_num_elements(&mut self, nelem: usize) -> bool {
        if nelem > self.queue_size {
            return false;
        }

        self.queue_next = nelem;

        true
    }
}

// libevdev-util.h

/// `NLONGS`, in 64-bit words.
pub const fn nlongs(x: usize) -> usize {
    x.div_ceil(64)
}

/// `startswith`: whether the first `len` bytes of `s` start with `prefix`.
pub fn startswith(s: &[u8], len: usize, prefix: &[u8]) -> bool {
    len >= prefix.len() && s.len() >= prefix.len() && &s[..prefix.len()] == prefix
}

/// `bit_is_set`.
pub fn bit_is_set(array: &[u64], bit: usize) -> bool {
    array[bit / 64] & (1u64 << (bit % 64)) != 0
}

/// `set_bit`.
pub fn set_bit(array: &mut [u64], bit: usize) {
    array[bit / 64] |= 1u64 << (bit % 64);
}

/// `clear_bit`.
pub fn clear_bit(array: &mut [u64], bit: usize) {
    array[bit / 64] &= !(1u64 << (bit % 64));
}

/// `set_bit_state`.
pub fn set_bit_state(array: &mut [u64], bit: usize, state: bool) {
    if state {
        set_bit(array, bit);
    } else {
        clear_bit(array, bit);
    }
}
