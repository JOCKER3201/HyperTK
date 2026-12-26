//! HyperTK, no upstream counterpart: serving interfaces from the main
//! thread.
//!
//! zbus's object server stores interfaces as `Send + Sync` objects and
//! requires their method futures to be `Send`, although on a [`Bus`] they
//! are polled on the loop's thread. An interface therefore holds no `Rc`
//! state; it reaches the service on the main thread through a
//! [`Forwarder`]: the method sends a request that carries a [`Reply`], the
//! main-thread handler answers it, the method awaits the answer. State the
//! interface's property getters read is a snapshot the service writes with
//! [`Served::update`], followed by the generated `<property>_changed`
//! emitters on [`Served::emitter`].
//!
//! ```ignore
//! enum Request { Notify(NotifyArgs, Reply<u32>) }
//! struct Iface { forward: Forwarder<Request> }
//! #[zbus::interface(name = "org.freedesktop.Notifications")]
//! impl Iface {
//!     async fn notify(&self, /* ... */) -> zbus::fdo::Result<u32> {
//!         self.forward.call(|reply| Request::Notify(args, reply)).await
//!             .map_err(|_| zbus::fdo::Error::Failed("the server is gone".into()))
//!     }
//! }
//! let (forward, registration) = forwarder(&event_loop, move |request| match request {
//!     Request::Notify(args, reply) => reply.send(server.notify(args)),
//! })?;
//! let served = Served::new(&bus, "/org/freedesktop/Notifications", Iface { forward }).await?;
//! ```

use std::fmt;
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use hypertk_core::{EventLoop, Registration, Sender, sleep, spawn_local};
use zbus::object_server::{Interface, SignalEmitter};
use zbus::zvariant::OwnedObjectPath;

use crate::bus::Bus;
use crate::error::Error;

/// An interface served at a path of a [`Bus`]; dropping it removes the
/// interface from the object server. `!Send`.
pub struct Served<I: Interface> {
    bus: Bus,
    path: OwnedObjectPath,
    emitter: SignalEmitter<'static>,
    removed: bool,
    _interface: PhantomData<fn() -> I>,
}

impl<I: Interface> fmt::Debug for Served<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Served")
            .field("interface", &I::name().as_str())
            .field("path", &self.path.as_str())
            .finish()
    }
}

/// How long one probe of [`await_dispatch`] waits for its answer, and how many
/// it sends at most.
const DISPATCH_PROBE: Duration = Duration::from_millis(50);
const DISPATCH_PROBES: u32 = 100;

/// Returns once the connection's object server dispatches method calls.
///
/// `ObjectServer::at` returns as soon as the interface is registered, but
/// the task that dispatches the calls starts on the connection's executor
/// and subscribes to the method calls only when it first runs: a call that
/// the connection reads before that is not dispatched, and its caller waits
/// for a reply that never comes (a polkit agent is called the moment its
/// registration is answered). The probe is a `Peer.Ping` to the connection's
/// own unique name, which the object server answers on any path; one that
/// is read too early is lost like that call, so it is sent again.
async fn await_dispatch(bus: &Bus) {
    let Some(me) = bus.unique_name() else {
        return;
    };
    for _ in 0..DISPATCH_PROBES {
        let probe = async {
            Some(
                bus.call(&me, "/", "org.freedesktop.DBus.Peer", "Ping", &())
                    .await,
            )
        };
        let late = async {
            sleep(DISPATCH_PROBE).await;
            None
        };
        match futures_lite::future::or(probe, late).await {
            Some(Ok(_)) => return,
            Some(Err(error)) => {
                log::debug!("probing the object server of {me} failed: {error}");
                return;
            }
            None => {}
        }
    }
    log::warn!("the object server of {me} did not answer a probe in time");
}

impl<I: Interface> Served<I> {
    /// Adds `interface` at `path` to the bus's object server (which starts
    /// on first use and answers `Introspectable`, `Properties` and `Peer`)
    /// and returns once the server dispatches method calls: a call sent
    /// after this returns is answered. An interface of the same name at
    /// that path is an error.
    pub async fn new(bus: &Bus, path: &str, interface: I) -> Result<Served<I>, Error> {
        let path = OwnedObjectPath::try_from(path)?;
        let added = bus
            .connection()
            .object_server()
            .at(path.as_str(), interface)
            .await?;
        if !added {
            return Err(Error::Bus(zbus::Error::InterfaceExists(
                I::name(),
                path.clone().into_inner(),
            )));
        }
        await_dispatch(bus).await;
        let emitter = SignalEmitter::new(bus.connection(), path.clone())?.into_owned();
        Ok(Served {
            bus: bus.clone(),
            path,
            emitter,
            removed: false,
            _interface: PhantomData,
        })
    }

    /// The object path.
    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    /// The bus it is served on.
    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    /// The emitter for the interface's signals and `<property>_changed`
    /// notifications.
    pub fn emitter(&self) -> &SignalEmitter<'static> {
        &self.emitter
    }

    /// Runs `f` on the served object (shared access).
    pub async fn get<R>(&self, f: impl FnOnce(&I) -> R) -> Result<R, Error> {
        let reference = self
            .bus
            .connection()
            .object_server()
            .interface::<_, I>(self.path.as_str())
            .await?;
        let guard = reference.get().await;
        Ok(f(&guard))
    }

    /// Runs `f` on the served object (exclusive access), e.g. to replace the
    /// snapshot its property getters read.
    pub async fn update<R>(&self, f: impl FnOnce(&mut I) -> R) -> Result<R, Error> {
        let reference = self
            .bus
            .connection()
            .object_server()
            .interface::<_, I>(self.path.as_str())
            .await?;
        let mut guard = reference.get_mut().await;
        Ok(f(&mut guard))
    }

    /// Removes the interface now.
    pub async fn remove(mut self) -> Result<(), Error> {
        self.removed = true;
        self.bus
            .connection()
            .object_server()
            .remove::<I, _>(self.path.as_str())
            .await?;
        Ok(())
    }
}

impl<I: Interface> Drop for Served<I> {
    fn drop(&mut self) {
        if self.removed || EventLoop::current().is_none() {
            return;
        }
        let bus = self.bus.clone();
        let path = self.path.clone();
        spawn_local(async move {
            if let Err(error) = bus
                .connection()
                .object_server()
                .remove::<I, _>(path.as_str())
                .await
            {
                log::debug!("removing a served D-Bus interface failed: {error}");
            }
        })
        .detach();
    }
}

// ---------------------------------------------------------------------------

/// The answer side of a forwarded call: `Send`; dropping it unanswered makes
/// the caller's [`Forwarder::call`] fail with [`Canceled`].
pub struct Reply<T> {
    shared: Arc<Mutex<Oneshot<T>>>,
}

struct Oneshot<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

impl<T> fmt::Debug for Reply<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

impl<T> Reply<T> {
    /// Answers the call.
    pub fn send(self, value: T) {
        let waker = {
            let mut shared = lock(&self.shared);
            shared.value = Some(value);
            shared.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        let waker = {
            let mut shared = lock(&self.shared);
            shared.closed = true;
            shared.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The handler dropped the [`Reply`] without answering, or the forwarder's
/// loop is gone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Canceled;

impl fmt::Display for Canceled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the forwarded call was not answered")
    }
}

impl std::error::Error for Canceled {}

impl From<Canceled> for zbus::fdo::Error {
    fn from(_: Canceled) -> zbus::fdo::Error {
        zbus::fdo::Error::Failed("the service did not answer".into())
    }
}

/// The waiting side of a forwarded call.
struct ReplyFuture<T> {
    shared: Arc<Mutex<Oneshot<T>>>,
}

impl<T> Future for ReplyFuture<T> {
    type Output = Result<T, Canceled>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut shared = lock(&self.shared);
        if let Some(value) = shared.value.take() {
            return Poll::Ready(Ok(value));
        }
        if shared.closed {
            return Poll::Ready(Err(Canceled));
        }
        shared.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Sends requests from interface code (any thread, `Send` futures) to a
/// handler on a loop's thread. `Clone + Send + Sync`.
pub struct Forwarder<Req> {
    sender: Sender<Req>,
}

impl<Req> Clone for Forwarder<Req> {
    fn clone(&self) -> Self {
        Forwarder {
            sender: self.sender.clone(),
        }
    }
}

impl<Req> fmt::Debug for Forwarder<Req> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Forwarder").finish_non_exhaustive()
    }
}

/// A forwarder whose requests run `handler` on `event_loop`'s thread (in
/// the order sent, one loop iteration later at the earliest). Dropping the
/// registration stops delivery; requests sent afterwards are dropped, and
/// calls waiting on them fail with [`Canceled`].
pub fn forwarder<Req: Send + 'static>(
    event_loop: &EventLoop,
    handler: impl FnMut(Req) + 'static,
) -> io::Result<(Forwarder<Req>, Registration)> {
    let (sender, registration) = event_loop.channel(handler)?;
    Ok((Forwarder { sender }, registration))
}

impl<Req: Send + 'static> Forwarder<Req> {
    /// Sends a request that needs no answer; `Err` gives it back when the
    /// loop is gone.
    pub fn send(&self, request: Req) -> Result<(), Req> {
        self.sender.send(request)
    }

    /// Sends the request `make` builds around a [`Reply`] and waits for the
    /// answer.
    pub async fn call<T: Send + 'static>(
        &self,
        make: impl FnOnce(Reply<T>) -> Req,
    ) -> Result<T, Canceled> {
        let shared = Arc::new(Mutex::new(Oneshot {
            value: None,
            closed: false,
            waker: None,
        }));
        let reply = Reply {
            shared: shared.clone(),
        };
        // A request the loop refuses is dropped with its Reply, which marks
        // the call canceled.
        drop(self.sender.send(make(reply)));
        ReplyFuture { shared }.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_answers_and_a_dropped_one_cancels() {
        let event_loop = EventLoop::new().unwrap();
        let (forward, _registration) = forwarder(&event_loop, |request: (u32, Reply<u32>)| {
            let (value, reply) = request;
            if value != 0 {
                reply.send(value * 2);
            }
        })
        .unwrap();
        let answered = event_loop
            .block_on({
                let forward = forward.clone();
                async move { forward.call(|reply| (21, reply)).await }
            })
            .unwrap();
        assert_eq!(answered, Ok(42));
        let canceled = event_loop
            .block_on(async move { forward.call(|reply| (0, reply)).await })
            .unwrap();
        assert_eq!(canceled, Err(Canceled));
    }

    #[test]
    fn forwarders_are_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Forwarder<u32>>();
        check::<Reply<String>>();
    }
}
