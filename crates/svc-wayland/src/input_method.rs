//! HyperTK, no upstream counterpart: the seat's input method, written from
//! input-method-unstable-v2 (as vendored by Hyprland 0.57.2) and
//! text-input-unstable-v3 (the content hints and purposes). Owner:
//! input-method. What the on-screen keyboard gets from it is what the QML
//! shell gets from the runtime's `InputMethod` (`Modules/Keyboard/RuntimeBridge.qml`;
//! learnt from the behaviour described there and in HyperDE's runtime patch,
//! nothing translated).
//!
//! **Lifecycle.** [`InputMethod::new`] binds `zwp_input_method_manager_v2`
//! (version 1) and sends `get_input_method(seat)`. While
//! [`InputMethod::is_enabled`] is false no `zwp_input_method_v2` exists
//! (`set_enabled(false)` destroys it, giving the seat back to another input
//! method; `set_enabled(true)` asks again, also after the compositor
//! refused one). `unavailable` (another input method runs) makes the
//! availability `Unavailable(Taken)`; the object is destroyed then (the
//! protocol says it is inert). The manager global's removal makes it
//! `Unavailable(Gone)`; a connection error too.
//!
//! **Double-buffered state.** `activate`, `deactivate`,
//! `surrounding_text`, `text_change_cause` and `content_type` change a
//! pending state; `done` applies it and counts (the serial `commit` sends is
//! the number of `done` events received by this `zwp_input_method_v2`).
//! After a `done` the pending surrounding text is none again and the pending
//! change cause input method (the protocol's "applied and set to initial
//! values on the next done"), so a `done` without them applies those
//! initial values; the activation and the content type stay until changed.
//! `activate` resets the pending surrounding text (to none), the change
//! cause (to input method) and the content type (to none/normal) before the
//! events that follow it, as the protocol says. On `done`, in this order:
//! the applied state is replaced; [`InputMethodEvent::Activated`] when the
//! pending state had an `activate` (also when it was active already: the
//! compositor re-activates a text input that is enabled anew, as toolkits do
//! when the user taps into the focused field);
//! [`InputMethodEvent::Deactivated`] when it had a `deactivate` and no
//! later `activate`; then [`InputMethodEvent::Done`] with what changed.
//!
//! **Requests.** `commit_string`, `set_preedit_string` and
//! `delete_surrounding_text` are queued by the compositor until `commit`;
//! [`InputMethod::commit_text`] is `commit_string` + `commit`. They are
//! refused with [`Error::Invalid`] while no text input is active (the
//! applied state) and with [`Error::Gone`] while unavailable; the
//! connection is flushed after each.
//!
//! **Popups.** [`InputMethod::popup_surface`] gives a caller's `wl_surface`
//! the input popup role (`get_input_popup_surface`); the compositor shows
//! it next to the text cursor while a text input is active and tells the
//! cursor's rectangle relative to the popup (`text_input_rectangle`). A
//! popup belongs to the current `zwp_input_method_v2`: when that one goes
//! (disabled, taken, gone) the popup becomes inert ([`InputPopup::is_alive`]
//! false); the caller makes a new one.
//!
//! Keyboard grabs (`grab_keyboard`) are not offered: the on-screen keyboard
//! does not need them (the QML runtime has none either).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use hypertk_core::Subscription;
use hypertk_core::geom::IRect;
use hypertk_protocols::input_method_unstable_v2::{
    CcZwpInputMethodManagerV2, CcZwpInputMethodV2, CcZwpInputPopupSurfaceV2,
    ZWP_INPUT_METHOD_MANAGER_V2_INTERFACE,
};
use hypertk_protocols::{BindError, GlobalList, wayland};
use hypertk_wayland_client::{Connection, Sp};

use crate::error::Error;

/// Content hint flags of the active text input, as text-input-unstable-v3
/// defines `zwp_text_input_v3.content_hint` (the values pass through
/// unchanged; unknown bits are kept).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContentHint(pub u32);

impl ContentHint {
    /// No special behaviour.
    pub const NONE: ContentHint = ContentHint(0x0);
    /// Suggest word completions.
    pub const COMPLETION: ContentHint = ContentHint(0x1);
    /// Suggest word corrections.
    pub const SPELLCHECK: ContentHint = ContentHint(0x2);
    /// Switch to uppercase letters at the start of a sentence.
    pub const AUTO_CAPITALIZATION: ContentHint = ContentHint(0x4);
    /// Prefer lowercase letters.
    pub const LOWERCASE: ContentHint = ContentHint(0x8);
    /// Prefer uppercase letters.
    pub const UPPERCASE: ContentHint = ContentHint(0x10);
    /// Prefer casing for titles and headings.
    pub const TITLECASE: ContentHint = ContentHint(0x20);
    /// Characters should be hidden.
    pub const HIDDEN_TEXT: ContentHint = ContentHint(0x40);
    /// Typed text should not be stored.
    pub const SENSITIVE_DATA: ContentHint = ContentHint(0x80);
    /// Just Latin characters should be entered.
    pub const LATIN: ContentHint = ContentHint(0x100);
    /// The text input is multiline.
    pub const MULTILINE: ContentHint = ContentHint(0x200);

    /// Whether every bit of `other` is set.
    pub fn contains(self, other: ContentHint) -> bool {
        self.0 & other.0 == other.0
    }
}

/// The content purpose of the active text input, as text-input-unstable-v3
/// defines `zwp_text_input_v3.content_purpose` (unknown values are kept).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContentPurpose(pub u32);

impl ContentPurpose {
    /// Default input, allowing all characters.
    pub const NORMAL: ContentPurpose = ContentPurpose(0);
    /// Allow only alphabetic characters.
    pub const ALPHA: ContentPurpose = ContentPurpose(1);
    /// Allow only digits.
    pub const DIGITS: ContentPurpose = ContentPurpose(2);
    /// Input a number (including decimal separator and sign).
    pub const NUMBER: ContentPurpose = ContentPurpose(3);
    /// Input a phone number.
    pub const PHONE: ContentPurpose = ContentPurpose(4);
    /// Input an URL.
    pub const URL: ContentPurpose = ContentPurpose(5);
    /// Input an email address.
    pub const EMAIL: ContentPurpose = ContentPurpose(6);
    /// Input a name of a person.
    pub const NAME: ContentPurpose = ContentPurpose(7);
    /// Input a password (combine with sensitive_data hint).
    pub const PASSWORD: ContentPurpose = ContentPurpose(8);
    /// Input is a numeric password (combine with sensitive_data hint).
    pub const PIN: ContentPurpose = ContentPurpose(9);
    /// Input a date.
    pub const DATE: ContentPurpose = ContentPurpose(10);
    /// Input a time.
    pub const TIME: ContentPurpose = ContentPurpose(11);
    /// Input a date and time.
    pub const DATETIME: ContentPurpose = ContentPurpose(12);
    /// Input for a terminal.
    pub const TERMINAL: ContentPurpose = ContentPurpose(13);
}

/// Why the surrounding text changed (`zwp_text_input_v3.change_cause`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChangeCause {
    /// `input_method` (0): the input method's own requests; the default.
    #[default]
    InputMethod,
    /// `other` (1, and any unknown value): the user or the application
    /// (the cursor moved by a tap, the field cleared).
    Other,
}

/// The surrounding text of the active text input. Offsets are bytes of the
/// UTF-8 text, as the protocol sends them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SurroundingText {
    /// The text around the cursor (not necessarily all of the field's).
    pub text: String,
    /// The cursor's byte offset.
    pub cursor: u32,
    /// The selection anchor's byte offset; equal to `cursor` without a
    /// selection.
    pub anchor: u32,
}

/// The applied state (after the last `done`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct InputMethodState {
    /// Whether a text input is active (the input method may commit).
    pub active: bool,
    /// The content hint (`NONE` while inactive or when none was sent).
    pub content_hint: ContentHint,
    /// The content purpose (`NORMAL` while inactive or when none was sent).
    pub content_purpose: ContentPurpose,
    /// The surrounding text; `None` while inactive or when the client sends
    /// none.
    pub surrounding_text: Option<SurroundingText>,
    /// Why the surrounding text changed last.
    pub text_change_cause: ChangeCause,
    /// The number of `done` events received by the current
    /// `zwp_input_method_v2` (what `commit` sends); reset to 0 when a new
    /// one is created.
    pub serial: u32,
}

/// Why the input method is not available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnavailableReason {
    /// The compositor refused it: another input method runs on the seat
    /// (`unavailable`).
    Taken,
    /// The manager global was removed, or the connection failed.
    Gone,
    /// [`InputMethod::set_enabled`]`(false)`.
    Disabled,
}

impl UnavailableReason {
    /// The QML runtime's name for it: `"taken"`, `"gone"`, `"disabled"`.
    /// (Its `"protocol"` is [`InputMethod::new`] failing with
    /// [`Error::Bind`]; its `"seat"` cannot happen: a seat is required.)
    pub fn as_str(self) -> &'static str {
        match self {
            UnavailableReason::Taken => "taken",
            UnavailableReason::Gone => "gone",
            UnavailableReason::Disabled => "disabled",
        }
    }
}

/// Whether the compositor accepted the input method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Availability {
    /// The compositor did not refuse it (it starts so after `new` and after
    /// `set_enabled(true)`).
    Available,
    /// Not available, and why.
    Unavailable(UnavailableReason),
}

/// What a `done` changed against the previously applied state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DoneChanges {
    /// `active` changed.
    pub active: bool,
    /// The surrounding text, cursor or anchor changed.
    pub surrounding_text: bool,
    /// The cursor's byte offset changed (also from none to some).
    pub cursor_moved: bool,
    /// The content hint or purpose changed (another kind of field).
    pub content_type: bool,
    /// The change cause changed.
    pub text_change_cause: bool,
}

/// What happened, delivered on the loop's thread in this order within one
/// `done`: `Activated` or `Deactivated`, then `Done`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputMethodEvent {
    /// The availability changed.
    Availability(Availability),
    /// A text input became active, or the active one was activated again.
    Activated,
    /// The active text input went away.
    Deactivated,
    /// The compositor applied a new state (every `done`).
    Done(DoneChanges),
}

/// A subscribed callback, shared with the round that runs it.
type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. A callback runs with no borrow held, so
/// it may subscribe, unsubscribe (also itself) or drop its owner.
struct Subscribers<T> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<T>)>>,
}

impl<T> Subscribers<T> {
    fn new() -> Subscribers<T> {
        Subscribers {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, callback: impl FnMut(&T) + 'static) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        id
    }

    fn remove(&self, id: u64) {
        // The callback may be running: it stays alive in `emit`'s snapshot.
        let removed = {
            let mut list = self.list.borrow_mut();
            list.iter()
                .position(|(other, _)| *other == id)
                .map(|index| list.remove(index))
        };
        drop(removed);
    }

    fn emit(&self, value: &T) {
        let snapshot: Vec<_> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            // Unsubscribed by an earlier callback of this round.
            if !self.list.borrow().iter().any(|(other, _)| *other == id) {
                continue;
            }
            // A callback that is running already (a nested emit) is skipped.
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(value);
            }
        }
    }
}

/// Sends buffered requests; a full socket is the event loop's business.
fn flush(conn: &Connection) {
    if let Err(error) = conn.flush()
        && error.kind() != std::io::ErrorKind::WouldBlock
    {
        log::debug!("input method: flushing the connection failed: {error}");
    }
}

/// The largest message the protocol carries (`WL_MAX_MESSAGE_SIZE`).
const MAX_MESSAGE: usize = 4096;

/// The size of a request carrying `text` and `extra` 32-bit arguments: the
/// 8-byte header, the string's length word, its bytes with the NUL padded
/// to 32 bits.
fn message_size(text: &str, extra: usize) -> usize {
    8 + 4 + (text.len() + 1).div_ceil(4) * 4 + 4 * extra
}

/// Refuses text that no message can carry.
fn check_text(text: &str, extra: usize) -> Result<(), Error> {
    if text.contains('\0') {
        return Err(Error::Invalid("the text holds a NUL character".to_owned()));
    }
    if message_size(text, extra) > MAX_MESSAGE {
        return Err(Error::Invalid(format!(
            "{} bytes of text do not fit in one message of {MAX_MESSAGE} bytes",
            text.len()
        )));
    }
    Ok(())
}

/// The pending (double-buffered) state between two `done` events.
#[derive(Clone, Default)]
struct Pending {
    active: bool,
    content_hint: ContentHint,
    content_purpose: ContentPurpose,
    surrounding_text: Option<SurroundingText>,
    text_change_cause: ChangeCause,
    /// An `activate` came with no later `deactivate`.
    activated: bool,
    /// A `deactivate` came with no later `activate`.
    deactivated: bool,
}

impl Pending {
    /// The values of an applied state, without the flags.
    fn of(state: &InputMethodState) -> Pending {
        Pending {
            active: state.active,
            content_hint: state.content_hint,
            content_purpose: state.content_purpose,
            surrounding_text: state.surrounding_text.clone(),
            text_change_cause: state.text_change_cause,
            activated: false,
            deactivated: false,
        }
    }
}

/// What changed between two applied states.
fn changes(old: &InputMethodState, new: &InputMethodState) -> DoneChanges {
    DoneChanges {
        active: old.active != new.active,
        surrounding_text: old.surrounding_text != new.surrounding_text,
        cursor_moved: old.surrounding_text.as_ref().map(|s| s.cursor)
            != new.surrounding_text.as_ref().map(|s| s.cursor),
        content_type: old.content_hint != new.content_hint
            || old.content_purpose != new.content_purpose,
        text_change_cause: old.text_change_cause != new.text_change_cause,
    }
}

/// The current `zwp_input_method_v2` and the flag its popups share.
struct Current {
    object: Sp<CcZwpInputMethodV2>,
    alive: Rc<Cell<bool>>,
}

/// Causes logged once.
const WARNED_INACTIVE: u8 = 1;
const WARNED_UNAVAILABLE: u8 = 2;

struct Inner {
    conn: Connection,
    seat: Sp<wayland::CcWlSeat>,
    manager: RefCell<Option<Sp<CcZwpInputMethodManagerV2>>>,
    /// A registry of its own: `global_remove` of the manager (the App's
    /// `GlobalList` has one removal handler, which `hypertk::Screens` uses).
    registry: RefCell<Option<Sp<wayland::CcWlRegistry>>>,
    enabled: Cell<bool>,
    availability: Cell<Availability>,
    current: RefCell<Option<Current>>,
    pending: RefCell<Pending>,
    state: RefCell<InputMethodState>,
    subscribers: Subscribers<InputMethodEvent>,
    warned: Cell<u8>,
}

impl Inner {
    fn warn_once(&self, cause: u8, message: &str) {
        let warned = self.warned.get();
        if warned & cause == 0 {
            self.warned.set(warned | cause);
            log::warn!("input method: {message}");
        }
    }

    /// Sends `get_input_method(seat)` and installs the handlers; false when
    /// the manager or the connection is gone.
    fn create(this: &Rc<Inner>) -> bool {
        let Some(manager) = this.manager.borrow().clone() else {
            return false;
        };
        let Some(proxy) = manager.send_get_input_method(&this.seat) else {
            return false;
        };
        let object = CcZwpInputMethodV2::new(proxy);
        let weak = Rc::downgrade(this);
        object.set_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                let mut pending = this.pending.borrow_mut();
                // `activate` resets the state the events before it set.
                *pending = Pending {
                    active: true,
                    activated: true,
                    ..Pending::default()
                };
            }
        });
        let weak = Rc::downgrade(this);
        object.set_deactivate(move |_| {
            if let Some(this) = weak.upgrade() {
                let mut pending = this.pending.borrow_mut();
                pending.active = false;
                pending.activated = false;
                pending.deactivated = true;
            }
        });
        let weak = Rc::downgrade(this);
        object.set_surrounding_text(move |_, text, cursor, anchor| {
            if let Some(this) = weak.upgrade() {
                this.pending.borrow_mut().surrounding_text = Some(SurroundingText {
                    text: text.to_owned(),
                    cursor,
                    anchor,
                });
            }
        });
        let weak = Rc::downgrade(this);
        object.set_text_change_cause(move |_, cause| {
            if let Some(this) = weak.upgrade() {
                this.pending.borrow_mut().text_change_cause = if cause.0 == 0 {
                    ChangeCause::InputMethod
                } else {
                    ChangeCause::Other
                };
            }
        });
        let weak = Rc::downgrade(this);
        object.set_content_type(move |_, hint, purpose| {
            if let Some(this) = weak.upgrade() {
                let mut pending = this.pending.borrow_mut();
                pending.content_hint = ContentHint(hint.0);
                pending.content_purpose = ContentPurpose(purpose.0);
            }
        });
        let weak = Rc::downgrade(this);
        object.set_done(move |_| {
            if let Some(this) = weak.upgrade() {
                Inner::apply(&this);
            }
        });
        let weak = Rc::downgrade(this);
        object.set_unavailable(move |_| {
            if let Some(this) = weak.upgrade() {
                log::debug!("input method: the compositor refused it (another one runs)");
                Inner::lose(&this, UnavailableReason::Taken);
            }
        });
        *this.pending.borrow_mut() = Pending::default();
        *this.state.borrow_mut() = InputMethodState::default();
        *this.current.borrow_mut() = Some(Current {
            object,
            alive: Rc::new(Cell::new(true)),
        });
        this.availability.set(Availability::Available);
        true
    }

    /// `done`: applies the pending state and tells the subscribers.
    fn apply(this: &Rc<Inner>) {
        let (activated, deactivated, done) = {
            let mut pending = this.pending.borrow_mut();
            let mut state = this.state.borrow_mut();
            let mut new = InputMethodState {
                active: pending.active,
                content_hint: pending.content_hint,
                content_purpose: pending.content_purpose,
                surrounding_text: pending.surrounding_text.clone(),
                text_change_cause: pending.text_change_cause,
                serial: state.serial.wrapping_add(1),
            };
            if !new.active {
                // Nothing of a text input while none is active.
                new = InputMethodState {
                    serial: new.serial,
                    ..InputMethodState::default()
                };
            }
            let done = changes(&state, &new);
            let flags = (pending.activated, pending.deactivated);
            // The pending state after `done`: the protocol resets the
            // surrounding text (to none) and the change cause (to input
            // method) at every `done`; the activation and the content type
            // stay until changed.
            *pending = Pending {
                surrounding_text: None,
                text_change_cause: ChangeCause::InputMethod,
                ..Pending::of(&new)
            };
            *state = new;
            (flags.0, flags.1, done)
        };
        if activated {
            this.subscribers.emit(&InputMethodEvent::Activated);
        } else if deactivated {
            this.subscribers.emit(&InputMethodEvent::Deactivated);
        }
        this.subscribers.emit(&InputMethodEvent::Done(done));
    }

    /// Destroys the current object (its popups turn inert) and makes the
    /// availability `Unavailable(reason)`: `Availability`, then
    /// `Deactivated` and `Done` when a text input was active.
    fn lose(this: &Rc<Inner>, reason: UnavailableReason) {
        let current = this.current.borrow_mut().take();
        if let Some(current) = current {
            current.alive.set(false);
            // Dropping the last handle of the proxy sends `destroy`.
            drop(current);
            flush(&this.conn);
        }
        let (was_active, done) = {
            let mut state = this.state.borrow_mut();
            let old = std::mem::take(&mut *state);
            *this.pending.borrow_mut() = Pending::default();
            (old.active, changes(&old, &state))
        };
        let availability = Availability::Unavailable(reason);
        if this.availability.replace(availability) != availability {
            this.subscribers
                .emit(&InputMethodEvent::Availability(availability));
        }
        if was_active {
            this.subscribers.emit(&InputMethodEvent::Deactivated);
            this.subscribers.emit(&InputMethodEvent::Done(done));
        }
    }

    /// The manager global was removed (or the connection failed).
    fn gone(this: &Rc<Inner>) {
        let manager = this.manager.borrow_mut().take();
        drop(manager);
        Inner::lose(this, UnavailableReason::Gone);
    }

    /// The object to send a text request on: [`Error::Gone`] while
    /// unavailable, [`Error::Invalid`] while no text input is active.
    fn target(this: &Rc<Inner>) -> Result<Sp<CcZwpInputMethodV2>, Error> {
        if this.conn.get_error().is_some()
            && this.availability.get() != Availability::Unavailable(UnavailableReason::Gone)
        {
            Inner::gone(this);
        }
        let object = this
            .current
            .borrow()
            .as_ref()
            .map(|current| current.object.clone());
        let Some(object) = object.filter(|_| this.availability.get() == Availability::Available)
        else {
            this.warn_once(WARNED_UNAVAILABLE, "requests refused while unavailable");
            return Err(Error::Gone);
        };
        if !this.state.borrow().active {
            this.warn_once(
                WARNED_INACTIVE,
                "requests refused while no text input is active",
            );
            return Err(Error::Invalid("no text input is active".to_owned()));
        }
        Ok(object)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(current) = self.current.get_mut().take() {
            current.alive.set(false);
        }
        drop(self.manager.get_mut().take());
        flush(&self.conn);
    }
}

/// The seat's input method. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct InputMethod {
    inner: Rc<Inner>,
}

impl fmt::Debug for InputMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputMethod")
            .field("enabled", &self.inner.enabled.get())
            .field("availability", &self.inner.availability.get())
            .field("active", &self.inner.state.borrow().active)
            .finish_non_exhaustive()
    }
}

impl InputMethod {
    /// Binds `zwp_input_method_manager_v2` (`1`) on `conn` (the `App`'s)
    /// and asks for the input method of `seat` (the `App`'s). Errors:
    /// [`Error::Bind`] when the compositor lacks the global (the QML
    /// runtime's `"protocol"`), [`Error::Gone`] when the connection failed.
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        seat: &Sp<wayland::CcWlSeat>,
    ) -> Result<InputMethod, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let interface = &ZWP_INPUT_METHOD_MANAGER_V2_INTERFACE;
        let info = globals
            .find(interface.name)
            .ok_or(BindError::Missing(interface.name))?;
        let manager =
            CcZwpInputMethodManagerV2::new(globals.bind_global(&info, interface, 1..=1)?);
        let inner = Rc::new(Inner {
            conn: conn.clone(),
            seat: seat.clone(),
            manager: RefCell::new(Some(manager)),
            registry: RefCell::new(None),
            enabled: Cell::new(true),
            availability: Cell::new(Availability::Available),
            current: RefCell::new(None),
            pending: RefCell::new(Pending::default()),
            state: RefCell::new(InputMethodState::default()),
            subscribers: Subscribers::new(),
            warned: Cell::new(0),
        });
        if !Inner::create(&inner) {
            return Err(Error::Gone);
        }
        // The manager's removal, watched on a registry of its own.
        let display = wayland::CcWlDisplay::new(conn.display().create_wrapper());
        if let Some(proxy) = display.send_get_registry() {
            let registry = wayland::CcWlRegistry::new(proxy);
            let weak = Rc::downgrade(&inner);
            let name = info.name;
            registry.set_global_remove(move |_, removed| {
                if removed == name
                    && let Some(inner) = weak.upgrade()
                {
                    log::debug!("input method: the manager global was removed");
                    Inner::gone(&inner);
                }
            });
            *inner.registry.borrow_mut() = Some(registry);
        }
        flush(conn);
        Ok(InputMethod { inner })
    }

    /// Whether the input method is wanted (default true).
    pub fn is_enabled(&self) -> bool {
        self.inner.enabled.get()
    }

    /// False destroys the `zwp_input_method_v2` (the seat is given back,
    /// availability `Unavailable(Disabled)`, a `Deactivated` and a `Done`
    /// follow when a text input was active); true creates a new one
    /// (availability `Available` until the compositor refuses it). Nothing
    /// when unchanged.
    pub fn set_enabled(&self, enabled: bool) {
        let inner = &self.inner;
        let was = inner.enabled.replace(enabled);
        if enabled {
            // Also after the compositor refused the last one.
            if inner.current.borrow().is_some() {
                return;
            }
            if inner.manager.borrow().is_none() {
                // Gone: nothing to ask.
                return;
            }
            if Inner::create(inner) {
                log::debug!("input method: enabled");
                flush(&inner.conn);
                inner
                    .subscribers
                    .emit(&InputMethodEvent::Availability(Availability::Available));
            } else {
                Inner::gone(inner);
            }
        } else if was {
            if inner.availability.get() == Availability::Unavailable(UnavailableReason::Gone) {
                return;
            }
            log::debug!("input method: disabled");
            Inner::lose(inner, UnavailableReason::Disabled);
        }
    }

    /// The current availability.
    pub fn availability(&self) -> Availability {
        self.inner.availability.get()
    }

    /// Whether available.
    pub fn is_available(&self) -> bool {
        self.availability() == Availability::Available
    }

    /// The applied state.
    pub fn state(&self) -> InputMethodState {
        self.inner.state.borrow().clone()
    }

    /// Whether a text input is active (applied state).
    pub fn is_active(&self) -> bool {
        self.state().active
    }

    /// Queues text to insert at the cursor, replacing the selection and any
    /// preedit text; applied by the next [`InputMethod::commit`].
    pub fn commit_string(&self, text: &str) -> Result<(), Error> {
        check_text(text, 0)?;
        let object = Inner::target(&self.inner)?;
        // Never the text itself: it may be a password.
        log::debug!("input method: commit_string of {} bytes", text.len());
        object.send_commit_string(text);
        flush(&self.inner.conn);
        Ok(())
    }

    /// Queues preedit text at the cursor; `cursor_begin` and `cursor_end`
    /// are byte offsets into it, both -1 to hide the cursor.
    pub fn set_preedit_string(
        &self,
        text: &str,
        cursor_begin: i32,
        cursor_end: i32,
    ) -> Result<(), Error> {
        check_text(text, 2)?;
        let object = Inner::target(&self.inner)?;
        log::debug!("input method: set_preedit_string of {} bytes", text.len());
        object.send_set_preedit_string(text, cursor_begin, cursor_end);
        flush(&self.inner.conn);
        Ok(())
    }

    /// Queues the deletion of `before` bytes before and `after` bytes after
    /// the cursor (or the selection) of the surrounding text.
    pub fn delete_surrounding_text(&self, before: u32, after: u32) -> Result<(), Error> {
        let object = Inner::target(&self.inner)?;
        object.send_delete_surrounding_text(before, after);
        flush(&self.inner.conn);
        Ok(())
    }

    /// Applies the queued requests: `commit(serial)` with the number of
    /// `done` events received.
    pub fn commit(&self) -> Result<(), Error> {
        let object = Inner::target(&self.inner)?;
        let serial = self.inner.state.borrow().serial;
        object.send_commit(serial);
        flush(&self.inner.conn);
        Ok(())
    }

    /// `commit_string(text)` then `commit()`.
    pub fn commit_text(&self, text: &str) -> Result<(), Error> {
        self.commit_string(text)?;
        self.commit()
    }

    /// Gives `surface` (of the caller's connection, without a role) the
    /// input popup role. Errors: [`Error::Gone`] while no
    /// `zwp_input_method_v2` exists.
    ///
    /// # Panics
    ///
    /// When `surface`'s proxy was destroyed already (a bug of the caller).
    pub fn popup_surface(&self, surface: &Sp<wayland::CcWlSurface>) -> Result<InputPopup, Error> {
        assert!(
            surface.proxy().is_some(),
            "InputMethod::popup_surface needs a surface that was not destroyed"
        );
        let inner = &self.inner;
        let (object, alive) = inner
            .current
            .borrow()
            .as_ref()
            .map(|current| (current.object.clone(), current.alive.clone()))
            .ok_or(Error::Gone)?;
        let proxy = object
            .send_get_input_popup_surface(surface)
            .ok_or(Error::Gone)?;
        let popup = CcZwpInputPopupSurfaceV2::new(proxy);
        let popup_inner = Rc::new(PopupInner {
            conn: inner.conn.clone(),
            popup: RefCell::new(None),
            alive,
            rectangle: Cell::new(None),
            subscribers: Subscribers::new(),
        });
        let weak = Rc::downgrade(&popup_inner);
        popup.set_text_input_rectangle(move |_, x, y, width, height| {
            if let Some(popup) = weak.upgrade() {
                let rectangle = IRect {
                    x,
                    y,
                    width,
                    height,
                };
                popup.rectangle.set(Some(rectangle));
                popup.subscribers.emit(&rectangle);
            }
        });
        *popup_inner.popup.borrow_mut() = Some(popup);
        flush(&inner.conn);
        Ok(InputPopup { inner: popup_inner })
    }

    /// Calls `callback` for every event, in order, on the loop's thread.
    pub fn subscribe(&self, callback: impl FnMut(&InputMethodEvent) + 'static) -> Subscription {
        let id = self.inner.subscribers.add(callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.remove(id);
            }
        })
    }
}

/// A surface with the input popup role. Dropping it destroys the role
/// object (the surface stays the caller's). `!Send`.
pub struct InputPopup {
    inner: Rc<PopupInner>,
}

struct PopupInner {
    conn: Connection,
    popup: RefCell<Option<Sp<CcZwpInputPopupSurfaceV2>>>,
    /// Shared with its `zwp_input_method_v2`: false once that one is gone.
    alive: Rc<Cell<bool>>,
    rectangle: Cell<Option<IRect>>,
    subscribers: Subscribers<IRect>,
}

impl Drop for PopupInner {
    fn drop(&mut self) {
        // Dropping the last handle of the proxy sends `destroy` (the role
        // object outlives its input method in the compositor).
        drop(self.popup.get_mut().take());
        flush(&self.conn);
    }
}

impl fmt::Debug for InputPopup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputPopup")
            .field("alive", &self.inner.alive.get())
            .field("text_input_rectangle", &self.inner.rectangle.get())
            .finish_non_exhaustive()
    }
}

impl InputPopup {
    /// The text cursor's rectangle relative to the popup surface, from the
    /// last `text_input_rectangle`; `None` before the first.
    pub fn text_input_rectangle(&self) -> Option<IRect> {
        self.inner.rectangle.get()
    }

    /// Whether its `zwp_input_method_v2` still exists.
    pub fn is_alive(&self) -> bool {
        self.inner.alive.get()
    }

    /// Calls `callback` with every `text_input_rectangle`.
    pub fn subscribe(&self, callback: impl FnMut(&IRect) + 'static) -> Subscription {
        let id = self.inner.subscribers.add(callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.remove(id);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_bounded_to_4096_bytes() {
        // 8 header + 4 length + 4084 text bytes and the NUL = 4097 rounded.
        assert_eq!(message_size("", 0), 16);
        assert_eq!(message_size("abc", 0), 16);
        assert_eq!(message_size("abcd", 0), 20);
        let fits = "a".repeat(4096 - 12 - 1);
        assert!(check_text(&fits, 0).is_ok());
        let too_long = "a".repeat(4096 - 12);
        assert!(matches!(check_text(&too_long, 0), Err(Error::Invalid(_))));
        // The preedit string carries two more words.
        assert!(matches!(check_text(&fits, 2), Err(Error::Invalid(_))));
        assert!(matches!(check_text("a\0b", 0), Err(Error::Invalid(_))));
    }

    #[test]
    fn changes_compare_every_part() {
        let old = InputMethodState::default();
        let new = InputMethodState {
            active: true,
            content_hint: ContentHint::MULTILINE,
            content_purpose: ContentPurpose::EMAIL,
            surrounding_text: Some(SurroundingText {
                text: "x".to_owned(),
                cursor: 1,
                anchor: 1,
            }),
            text_change_cause: ChangeCause::Other,
            serial: 1,
        };
        let all = changes(&old, &new);
        assert!(
            all.active
                && all.surrounding_text
                && all.cursor_moved
                && all.content_type
                && all.text_change_cause
        );
        let mut same_cursor = new.clone();
        same_cursor.surrounding_text = Some(SurroundingText {
            text: "y".to_owned(),
            cursor: 1,
            anchor: 0,
        });
        let some = changes(&new, &same_cursor);
        assert!(some.surrounding_text && !some.cursor_moved && !some.active);
        assert_eq!(UnavailableReason::Taken.as_str(), "taken");
        assert_eq!(UnavailableReason::Gone.as_str(), "gone");
        assert_eq!(UnavailableReason::Disabled.as_str(), "disabled");
    }
}
