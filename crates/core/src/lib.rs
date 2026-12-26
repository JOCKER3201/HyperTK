//! HyperTK, no upstream counterpart: the event loop, timers, wakers, signals,
//! file watches, local async executor and the services' [`Subscription`].
//!
//! The public interface is fixed in docs/API.md, section 3.
//!
//! One [`EventLoop`] per thread (the main thread in practice): a single
//! `epoll` set with timerfd timers, eventfd wakers and channels, a signalfd
//! for SIGTERM/SIGINT/SIGCHLD, inotify watches, idle callbacks, external
//! sources with a prepare/dispatch protocol (the Wayland connection), and a
//! local executor whose tasks are polled on the loop's thread. The loop and
//! everything registered with it is `!Send`, except [`Waker`] and [`Sender`],
//! which exist to be used from other threads.
//!
//! Signals: [`EventLoop::new`] blocks SIGTERM, SIGINT and SIGCHLD in the
//! calling thread, so create the loop before starting any other thread (they
//! inherit the mask; a process-directed signal then reaches the signalfd
//! instead of a thread without the mask). The standard library lets spawned
//! children inherit the blocked mask: call [`reset_mask_in_child`] on every
//! `Command` spawned from such a thread.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod channel;
pub mod event_loop;
pub mod executor;
pub mod geom;
pub mod log;
pub mod signal;
pub mod subscription;
pub mod testing;
pub mod timer;
pub mod watch;
pub mod xdg;

pub use channel::{Sender, Waker};
pub use event_loop::{EventLoop, Interest, Readiness, Registration, Source};
pub use executor::{Sleep, Task, sleep, spawn_local, yield_now};
pub use signal::{Signal, SignalInfo, reset_mask_in_child};
pub use subscription::Subscription;
pub use timer::Timer;
pub use watch::{WatchEvent, WatchMask};
pub use xdg::XdgDirs;

/// The version every HyperTK crate and program reports.
pub const VERSION: &str = "0.0.1";
