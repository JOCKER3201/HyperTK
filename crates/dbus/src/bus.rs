//! HyperTK, no upstream counterpart: zbus connections on the local executor.

use std::cell::RefCell;
use std::fmt;
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use hypertk_core::{Task, spawn_local};

use crate::error::Error;

/// The reply timeout of method calls (libdbus's default of 25 s).
pub const DEFAULT_METHOD_TIMEOUT: Duration = Duration::from_secs(25);

/// The two buses of the D-Bus specification.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BusKind {
    /// The session bus (`$DBUS_SESSION_BUS_ADDRESS`, else
    /// `$XDG_RUNTIME_DIR/bus`).
    Session,
    /// The system bus (`$DBUS_SYSTEM_BUS_ADDRESS`, else
    /// `unix:path=/var/run/dbus/system_bus_socket`).
    System,
}

/// A D-Bus connection driven by the thread's `hypertk_core::EventLoop`.
///
/// The connection is built with zbus's internal executor thread turned off;
/// a task on the local executor ticks zbus's executor for as long as the
/// `Bus` lives, so zbus's own tasks (socket reader, signal routing, the
/// object server's dispatch, property caches of `zbus::Proxy`) are polled
/// on the loop's thread. Keep a `Bus` alive while its
/// [`connection`](Bus::connection) is used: a `zbus::Connection` cloned out
/// of it stalls once every `Bus` handle is dropped.
///
/// Cheap to clone (an `Rc`); `!Send`.
#[derive(Clone)]
pub struct Bus {
    inner: Rc<BusInner>,
}

struct BusInner {
    connection: zbus::Connection,
    kind: Option<BusKind>,
    _ticker: Task<()>,
}

impl fmt::Debug for Bus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bus")
            .field("kind", &self.inner.kind)
            .field("unique_name", &self.unique_name())
            .finish()
    }
}

/// The per-thread shared connection of one bus kind.
enum Shared {
    None,
    Connecting(Vec<Waker>),
    Ready(Weak<BusInner>),
}

thread_local! {
    static SHARED: RefCell<[Shared; 2]> = const { RefCell::new([Shared::None, Shared::None]) };
}

fn slot(kind: BusKind) -> usize {
    match kind {
        BusKind::Session => 0,
        BusKind::System => 1,
    }
}

/// Resets a `Connecting` slot (and wakes the waiters) when the connecting
/// future is dropped before it finished.
struct ConnectingGuard {
    kind: BusKind,
    armed: bool,
}

impl Drop for ConnectingGuard {
    fn drop(&mut self) {
        if self.armed {
            finish_shared(self.kind, None);
        }
    }
}

fn finish_shared(kind: BusKind, bus: Option<&Bus>) {
    let wakers = SHARED.with(|shared| {
        let mut shared = shared.borrow_mut();
        let state = match bus {
            Some(bus) => Shared::Ready(Rc::downgrade(&bus.inner)),
            None => Shared::None,
        };
        match std::mem::replace(&mut shared[slot(kind)], state) {
            Shared::Connecting(wakers) => wakers,
            _ => Vec::new(),
        }
    });
    for waker in wakers {
        waker.wake();
    }
}

impl Bus {
    /// The thread's shared session bus, connecting on first use. Concurrent
    /// first calls wait for the same connection; the connection closes when
    /// the last handle is dropped (the next call connects again).
    pub async fn session() -> Result<Bus, Error> {
        Bus::shared(BusKind::Session).await
    }

    /// The thread's shared system bus, as [`Bus::session`].
    pub async fn system() -> Result<Bus, Error> {
        Bus::shared(BusKind::System).await
    }

    async fn shared(kind: BusKind) -> Result<Bus, Error> {
        // Ready: hand out the connection. Connecting: wait for it. None (or
        // a connection that closed): this call connects.
        let ready = poll_fn(|cx| {
            SHARED.with(|shared| {
                let mut shared = shared.borrow_mut();
                let entry = &mut shared[slot(kind)];
                match entry {
                    Shared::Ready(weak) => match weak.upgrade() {
                        Some(inner) => Poll::Ready(Some(Bus { inner })),
                        None => {
                            *entry = Shared::Connecting(Vec::new());
                            Poll::Ready(None)
                        }
                    },
                    Shared::Connecting(wakers) => {
                        if !wakers.iter().any(|waker| waker.will_wake(cx.waker())) {
                            wakers.push(cx.waker().clone());
                        }
                        Poll::Pending
                    }
                    Shared::None => {
                        *entry = Shared::Connecting(Vec::new());
                        Poll::Ready(None)
                    }
                }
            })
        })
        .await;
        if let Some(bus) = ready {
            return Ok(bus);
        }
        let mut guard = ConnectingGuard { kind, armed: true };
        let result = Bus::connect(kind).await;
        guard.armed = false;
        // Waiters woken after a failure find the slot empty and try again
        // themselves.
        finish_shared(kind, result.as_ref().ok());
        result
    }

    /// A new connection to the session or system bus, not shared.
    pub async fn connect(kind: BusKind) -> Result<Bus, Error> {
        let builder = match kind {
            BusKind::Session => zbus::connection::Builder::session()?,
            BusKind::System => zbus::connection::Builder::system()?,
        };
        Bus::build(builder, Some(kind)).await
    }

    /// A new connection to the bus at `address` (a D-Bus address such as
    /// `unix:path=/tmp/htk-x/bus`), not shared: tests with a private
    /// daemon, a second bus.
    pub async fn connect_address(address: &str) -> Result<Bus, Error> {
        let builder = zbus::connection::Builder::address(address)?;
        Bus::build(builder, None).await
    }

    async fn build(
        builder: zbus::connection::Builder<'_>,
        kind: Option<BusKind>,
    ) -> Result<Bus, Error> {
        let connection = builder
            .internal_executor(false)
            .method_timeout(DEFAULT_METHOD_TIMEOUT)
            .build()
            .await?;
        let executor = connection.executor().clone();
        let ticker = spawn_local(async move {
            loop {
                executor.tick().await;
            }
        });
        Ok(Bus {
            inner: Rc::new(BusInner {
                connection,
                kind,
                _ticker: ticker,
            }),
        })
    }

    /// The zbus connection (proxies, method calls, the object server).
    pub fn connection(&self) -> &zbus::Connection {
        &self.inner.connection
    }

    /// Which bus this is; `None` for [`Bus::connect_address`].
    pub fn kind(&self) -> Option<BusKind> {
        self.inner.kind
    }

    /// The connection's unique name (`:1.42`).
    pub fn unique_name(&self) -> Option<String> {
        self.inner
            .connection
            .unique_name()
            .map(|name| name.to_string())
    }

    /// Whether both handles are the same connection.
    pub fn same(&self, other: &Bus) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// Calls a method and returns the reply message (the building block of
    /// the other helpers; error replies become [`Error::Method`]).
    pub async fn call<B>(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> Result<zbus::Message, Error>
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        Ok(self
            .inner
            .connection
            .call_method(Some(destination), path, Some(interface), method, body)
            .await?)
    }
}

/// Where a message arrived in the connection's receive stream. Replies and
/// signals are ordered by it as the bus delivered them (serial numbers are
/// not: the bus driver numbers a broadcast signal from the counter of the
/// connection that caused it).
pub(crate) fn position(message: &zbus::Message) -> zbus::message::Sequence {
    message.recv_position()
}

/// The receive position of a reply, also of an error reply carried in the
/// error.
pub(crate) fn reply_position(
    result: &Result<zbus::Message, zbus::Error>,
) -> Option<zbus::message::Sequence> {
    match result {
        Ok(message) => Some(position(message)),
        Err(zbus::Error::MethodError(_, _, message)) => Some(position(message)),
        Err(_) => None,
    }
}
