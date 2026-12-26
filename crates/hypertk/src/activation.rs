//! HyperTK, no upstream counterpart: activation tokens
//! (`xdg-activation-v1`). Group C (tk-windows).
//!
//! A launcher asks the compositor for a token and passes it to the
//! launched program (`XDG_ACTIVATION_TOKEN`, or `hypertk-svc-desktop`'s
//! launch as a string), so the program's window may take focus.
//!
//! `request_activation_token`: binds `xdg_activation_v1` (on first use),
//! `get_activation_token`, then `set_serial(serial, seat)` with the seat's
//! last input serial when `ActivationRequest::with_serial` (the
//! compositor may refuse focus without it), `set_app_id` when given,
//! `set_surface` with the window's surface when given (the requesting
//! surface should have keyboard focus), `commit`; the `done(token)` event
//! calls `done(Some(token))` on the loop's thread and destroys the token
//! object. Without the protocol, when the request cannot be sent (the
//! activation object is gone) or when the connection fails while sending
//! it, `done(None)` runs on the next loop iteration (callers then launch
//! without a token): `done` always runs, once.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use hypertk_core::EventLoop;
use hypertk_protocols::wayland::{CcWlSeat, CcWlSurface};
use hypertk_protocols::xdg_activation_v1::{CcXdgActivationTokenV1, CcXdgActivationV1};
use hypertk_wayland_client::{Connection, Sp};

use crate::app::App;
use crate::reactive::batch;
use crate::window::Window;

/// What to ask a token for.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivationRequest {
    /// The app id of the program to launch.
    pub app_id: Option<String>,
    /// The window the request comes from.
    pub window: Option<Window>,
    /// Attach the seat's last input serial (default true).
    pub with_serial: bool,
}

impl Default for ActivationRequest {
    fn default() -> Self {
        ActivationRequest {
            app_id: None,
            window: None,
            with_serial: true,
        }
    }
}

/// What gets a token.
type TokenDone = Box<dyn FnOnce(String)>;

/// Sends a token request (`get_activation_token`, `set_serial`,
/// `set_app_id`, `set_surface`, `commit`); `done` gets the token on
/// `done`, after which the token object is destroyed.
pub(crate) fn request_token(
    activation: &Sp<CcXdgActivationV1>,
    serial: Option<(u32, &Sp<CcWlSeat>)>,
    app_id: Option<&str>,
    surface: Option<&Sp<CcWlSurface>>,
    done: impl FnOnce(String) + 'static,
) -> bool {
    let Some(proxy) = activation.send_get_activation_token() else {
        return false;
    };
    let token = CcXdgActivationTokenV1::new(proxy);
    // The token object lives (holding its handler) until `done`.
    let alive: Rc<RefCell<Option<Sp<CcXdgActivationTokenV1>>>> = Rc::default();
    let done: RefCell<Option<TokenDone>> = RefCell::new(Some(Box::new(done)));
    {
        let alive = alive.clone();
        token.set_done(move |token, value| {
            token.send_destroy();
            let done = done.borrow_mut().take();
            let keep = alive.borrow_mut().take();
            if let Some(done) = done {
                done(value.to_owned());
            }
            drop(keep);
        });
    }
    *alive.borrow_mut() = Some(token.clone());
    if let Some((serial, seat)) = serial {
        token.send_set_serial(serial, seat);
    }
    if let Some(app_id) = app_id {
        token.send_set_app_id(app_id);
    }
    if let Some(surface) = surface {
        token.send_set_surface(surface);
    }
    token.send_commit();
    true
}

/// `App::request_activation_token`'s work: `done(Some(token))` when the
/// compositor answers; `done(None)` on the next loop iteration when there
/// is no `xdg_activation_v1`, when the request cannot be sent (the
/// activation object is gone: `get_activation_token` makes no proxy), or
/// when the connection fails while flushing it (no answer can come).
/// `done` runs once.
pub(crate) fn request_token_or_none(
    event_loop: &EventLoop,
    conn: &Connection,
    activation: Option<&Sp<CcXdgActivationV1>>,
    serial: Option<(u32, &Sp<CcWlSeat>)>,
    app_id: Option<&str>,
    surface: Option<&Sp<CcWlSurface>>,
    done: impl FnOnce(Option<String>) + 'static,
) {
    type Done = Box<dyn FnOnce(Option<String>)>;
    let done: Rc<RefCell<Option<Done>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let fail = {
        let done = done.clone();
        move || {
            let done = done.borrow_mut().take();
            if let Some(done) = done {
                event_loop.add_idle(move || batch(|| done(None))).detach();
            }
        }
    };
    let Some(activation) = activation else {
        fail();
        return;
    };
    let answer = done.clone();
    let sent = request_token(activation, serial, app_id, surface, move |token| {
        let done = answer.borrow_mut().take();
        if let Some(done) = done {
            batch(|| done(Some(token)));
        }
    });
    if !sent {
        log::warn!("activation token: the request cannot be sent");
        fail();
        return;
    }
    if let Err(e) = conn.flush()
        && e.kind() != std::io::ErrorKind::WouldBlock
    {
        log::warn!("activation token: {e}");
        fail();
    }
}

/// The shared state of [`TokenFuture`].
#[derive(Default)]
struct TokenSlot {
    result: Option<Option<String>>,
    waker: Option<Waker>,
}

/// The future of [`App::activation_token`].
struct TokenFuture {
    slot: Rc<RefCell<TokenSlot>>,
}

impl Future for TokenFuture {
    type Output = Option<String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<String>> {
        let mut slot = self.slot.borrow_mut();
        match slot.result.take() {
            Some(result) => Poll::Ready(result),
            None => {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl App {
    /// Asks for an activation token (see the module documentation).
    pub fn request_activation_token(
        &self,
        request: ActivationRequest,
        done: impl FnOnce(Option<String>) + 'static,
    ) {
        let inner = &self.inner;
        let activation = inner.activation();
        let seat = inner.seat.wl_seat();
        let serial = match (&seat, request.with_serial) {
            (Some(seat), true) => Some((inner.seat.last_serial(), seat)),
            _ => None,
        };
        let surface = request.window.as_ref().and_then(Window::surface);
        request_token_or_none(
            &inner.event_loop,
            &inner.conn,
            activation.as_ref(),
            serial,
            request.app_id.as_deref(),
            surface.as_ref(),
            done,
        );
    }

    /// The same as a future (polled on the app's local executor).
    pub async fn activation_token(&self, request: ActivationRequest) -> Option<String> {
        let slot: Rc<RefCell<TokenSlot>> = Rc::default();
        {
            let slot = slot.clone();
            self.request_activation_token(request, move |token| {
                let waker = {
                    let mut slot = slot.borrow_mut();
                    slot.result = Some(token);
                    slot.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        }
        TokenFuture { slot }.await
    }

    /// Activates `window` with a token (`xdg_activation_v1.activate`), as a
    /// program started with `XDG_ACTIVATION_TOKEN` does for its first
    /// window.
    pub fn activate_window(&self, token: &str, window: &Window) {
        let Some(activation) = self.inner.activation() else {
            return;
        };
        let Some(surface) = window.surface() else {
            log::debug!("activating an unmapped window");
            return;
        };
        activation.send_activate(token, &surface);
        if let Err(e) = self.inner.conn.flush()
            && e.kind() != std::io::ErrorKind::WouldBlock
        {
            log::warn!("activate: {e}");
        }
    }
}
