//! HyperTK, no upstream counterpart: receiving signals in order and from the
//! right sender (crate-private).
//!
//! - [`InOrder`] reads several `zbus::MessageStream`s of one connection as
//!   one stream in receive order. zbus's socket reader hands every message
//!   to all the streams it matches before it reads the next one, so when a
//!   message at position `p` is taken from one stream, every message before
//!   `p` is already waiting in the others: looking at them without waiting
//!   is enough to order them.
//! - [`Inbox`] is an unbounded local queue between a task that only drains
//!   streams and a task that works through them (and may await method calls
//!   while doing so). zbus's streams hold 64 messages; once one is full,
//!   zbus's socket reader waits for room and reads nothing else, not even the
//!   reply a task consuming that stream is waiting for. A stream must
//!   therefore never be left undrained while a method call is awaited.
//! - Sender checks. The bus routes a broadcast signal to a match rule's
//!   `sender` by the name's current owner, but it delivers a unicast signal
//!   (one whose destination is this connection) whatever its match rules
//!   say, and zbus compares a rule's sender with a message only when the rule
//!   names a unique name (D-Bus Specification, "Message Bus Routing" and
//!   "Match Rules"). Any peer can thus send this connection a signal that
//!   looks like logind's `Unlock` or UPower's `PropertiesChanged`. Signals of
//!   the bus driver must have the sender `org.freedesktop.DBus` (the daemon
//!   sets it; no connection can own that name; zbus parses this name as a
//!   unique name and checks it itself), signals of a well-known name the
//!   unique name that owned it when the signal was received.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use futures_lite::StreamExt;
use futures_lite::future::poll_once;
use zbus::message::Type as MessageType;
use zbus::names::BusName;
use zbus::{MatchRule, MessageStream};

use crate::bus::position;
use crate::error::Error;

/// The bus driver's name and the sender of its messages.
pub(crate) const DBUS_NAME: &str = "org.freedesktop.DBus";
/// The bus driver's object path.
pub(crate) const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// Several message streams of one connection, read in receive order.
pub(crate) struct InOrder {
    streams: Vec<MessageStream>,
    /// A message taken from each stream and not handed out yet.
    peeked: Vec<Option<zbus::Result<zbus::Message>>>,
    ended: Vec<bool>,
}

/// Where a message stands in the receive order; errors have no position
/// and go first.
fn order_of(item: &zbus::Result<zbus::Message>) -> Option<zbus::message::Sequence> {
    item.as_ref().ok().map(position)
}

impl InOrder {
    pub(crate) fn new(streams: Vec<MessageStream>) -> InOrder {
        let count = streams.len();
        InOrder {
            streams,
            peeked: (0..count).map(|_| None).collect(),
            ended: vec![false; count],
        }
    }

    /// The next message of any stream with the index of its stream; `None`
    /// once every stream ended.
    pub(crate) async fn next(&mut self) -> Option<(usize, zbus::Result<zbus::Message>)> {
        loop {
            // Take what is waiting, without waiting.
            for index in 0..self.streams.len() {
                if self.peeked[index].is_none() && !self.ended[index] {
                    match poll_once(self.streams[index].next()).await {
                        Some(Some(item)) => self.peeked[index] = Some(item),
                        Some(None) => self.ended[index] = true,
                        None => {}
                    }
                }
            }
            // The earliest of them: nothing earlier can be waiting elsewhere.
            let earliest = self
                .peeked
                .iter()
                .enumerate()
                .filter_map(|(index, item)| item.as_ref().map(|item| (index, order_of(item))))
                .min_by_key(|(_, order)| *order)
                .map(|(index, _)| index);
            if let Some(index) = earliest {
                let item = self.peeked[index].take()?;
                return Some((index, item));
            }
            if self.ended.iter().all(|ended| *ended) {
                return None;
            }
            // Nothing waits anywhere: wait for any stream.
            let (index, item) = {
                let streams = &mut self.streams;
                let ended = &self.ended;
                poll_fn(|cx| {
                    for (index, stream) in streams.iter_mut().enumerate() {
                        if ended[index] {
                            continue;
                        }
                        if let Poll::Ready(item) = stream.poll_next(cx) {
                            return Poll::Ready((index, item));
                        }
                    }
                    Poll::Pending
                })
                .await
            };
            match item {
                Some(item) => self.peeked[index] = Some(item),
                None => self.ended[index] = true,
            }
        }
    }
}

/// An unbounded queue from one local task to another.
pub(crate) struct Inbox<T> {
    queue: RefCell<VecDeque<T>>,
    waker: RefCell<Option<Waker>>,
}

impl<T> Inbox<T> {
    pub(crate) fn new() -> Rc<Inbox<T>> {
        Rc::new(Inbox {
            queue: RefCell::new(VecDeque::new()),
            waker: RefCell::new(None),
        })
    }

    pub(crate) fn push(&self, item: T) {
        self.queue.borrow_mut().push_back(item);
        let waker = self.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// The next item, waiting for one.
    pub(crate) async fn pop(&self) -> T {
        poll_fn(|cx| match self.queue.borrow_mut().pop_front() {
            Some(item) => Poll::Ready(item),
            None => {
                *self.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

/// The `NameOwnerChanged` rule for one name (`arg0`).
pub(crate) fn owner_changed_rule(name: &str) -> Result<MatchRule<'static>, Error> {
    Ok(MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(DBUS_NAME)?
        .path(DBUS_PATH)?
        .interface(DBUS_NAME)?
        .member("NameOwnerChanged")?
        .arg(0, name.to_owned())?
        .build()
        .to_owned())
}

/// Whether the bus driver sent `message`.
pub(crate) fn is_from_driver(message: &zbus::Message) -> bool {
    message
        .header()
        .sender()
        .is_some_and(|sender| sender.as_str() == DBUS_NAME)
}

/// The new owner announced by a `NameOwnerChanged` the driver sent; `None`
/// for any other message.
pub(crate) fn owner_change(message: &zbus::Message) -> Option<Option<String>> {
    if !is_from_driver(message) {
        return None;
    }
    let (_, _, new): (String, String, String) = message.body().deserialize().ok()?;
    Some((!new.is_empty()).then_some(new))
}

/// Who may send the signals of a rule, by the rule's sender.
pub(crate) enum SenderRule {
    /// The rule names no sender: anyone.
    Anyone,
    /// The bus driver (`org.freedesktop.DBus`; zbus parses it as a unique
    /// name, so zbus checks it too).
    Driver,
    /// A unique name: only it.
    Unique(String),
    /// A well-known name: its owner at the time.
    WellKnown(String),
}

impl SenderRule {
    pub(crate) fn of(sender: Option<&BusName<'_>>) -> SenderRule {
        match sender {
            None => SenderRule::Anyone,
            Some(BusName::Unique(name)) if name.as_str() == DBUS_NAME => SenderRule::Driver,
            Some(BusName::Unique(name)) => SenderRule::Unique(name.to_string()),
            Some(BusName::WellKnown(name)) if name.as_str() == DBUS_NAME => SenderRule::Driver,
            Some(BusName::WellKnown(name)) => SenderRule::WellKnown(name.to_string()),
        }
    }
}

/// Tracks the owner of a well-known name from the `NameOwnerChanged`
/// signals that arrive in order with the signals checked against it.
#[derive(Debug, Default)]
pub(crate) struct OwnerTrack {
    owner: Option<String>,
    /// The receive position of the `GetNameOwner` reply that seeded it;
    /// changes received before it are older.
    guard: zbus::message::Sequence,
}

impl OwnerTrack {
    /// Asks the bus for the owner of `name` (after the caller added the
    /// `NameOwnerChanged` rule).
    pub(crate) async fn seed(bus: &crate::Bus, name: &str) -> OwnerTrack {
        let reply = bus
            .connection()
            .call_method(
                Some(DBUS_NAME),
                DBUS_PATH,
                Some(DBUS_NAME),
                "GetNameOwner",
                &(name,),
            )
            .await;
        let guard = crate::bus::reply_position(&reply).unwrap_or_default();
        let owner = reply
            .ok()
            .and_then(|message| message.body().deserialize::<String>().ok())
            .filter(|owner| !owner.is_empty());
        OwnerTrack { owner, guard }
    }

    /// Applies a `NameOwnerChanged` received in order; returns the old and
    /// the new owner when it is newer than the seed and from the driver.
    pub(crate) fn apply(
        &mut self,
        message: &zbus::Message,
    ) -> Option<(Option<String>, Option<String>)> {
        if position(message) <= self.guard {
            return None;
        }
        let new = owner_change(message)?;
        let old = std::mem::replace(&mut self.owner, new.clone());
        Some((old, new))
    }

    /// Whether the owner sent `message`.
    pub(crate) fn sent(&self, message: &zbus::Message) -> bool {
        self.owner.as_deref().is_some_and(|owner| {
            message
                .header()
                .sender()
                .is_some_and(|sender| sender.as_str() == owner)
        })
    }
}

/// The answer to one queued request, awaited on the same thread.
pub(crate) struct Done<T> {
    value: RefCell<Option<T>>,
    waker: RefCell<Option<Waker>>,
}

impl<T> Done<T> {
    pub(crate) fn new() -> Rc<Done<T>> {
        Rc::new(Done {
            value: RefCell::new(None),
            waker: RefCell::new(None),
        })
    }

    pub(crate) fn send(&self, value: T) {
        *self.value.borrow_mut() = Some(value);
        let waker = self.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(crate) async fn wait(&self) -> T {
        poll_fn(|cx| match self.value.borrow_mut().take() {
            Some(value) => Poll::Ready(value),
            None => {
                *self.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}
