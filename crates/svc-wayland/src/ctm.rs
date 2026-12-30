//! HyperTK, no upstream counterpart: colour transformation matrices per
//! output, written from hyperwm-ctm-control-v1 (the vendored XML is
//! version 2, which adds the `blocked` event; this crate binds versions 1
//! and 2). Owner: svc-wayland-control.
//!
//! HyperWM's behaviour (`crates/compositor/src/protocols/ctm_control.rs`,
//! read for behaviour): only the first client that binds the manager
//! controls the CTMs; later managers are blocked and their requests are
//! silently ignored. A manager bound at version 2 is told so with
//! `blocked`: the handler logs it at info, destroys the manager (as the
//! XML asks the client to) and from then on [`CtmControl::set`] and
//! [`CtmControl::commit`] answer [`Error::Gone`]. A manager bound at
//! version 1 is never told, so it stays "alive" and its requests are
//! ignored without any sign. `set_ctm_for_output` stores a matrix per
//! output; a component that is not finite or is negative is a protocol
//! error (`invalid_matrix`) that ends the client, so [`CtmControl::set`]
//! refuses it locally ([`Error::Invalid`]) and sends nothing. `commit`
//! applies the stored matrices, and identity to every output without one
//! (possibly animated, `render:ctm_animation`). Destroying the manager
//! resets every output to identity (a blocked manager resets nothing).
//! Colour inversion cannot be a CTM (it needs an offset); the shell keeps
//! it in the screen shader.
//!
//! The components travel as `wl_fixed_t` (24.8 fixed point), so a component
//! above [`Ctm::MAX_COMPONENT`] cannot be sent and [`CtmControl::set`]
//! refuses it too.

use std::cell::Cell;
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_protocols::GlobalList;
use hypertk_protocols::hyperwm_ctm_control_v1::{
    CcHyperwmCtmControlManagerV1, HYPERWM_CTM_CONTROL_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::wayland::{CcWlOutput, WL_OUTPUT_INTERFACE};
use hypertk_wayland_client::{Connection, Fixed, Proxy, Sp};

use crate::error::Error;
use crate::gamma::whitepoint;

/// A 3×3 colour matrix, row-major: `out = M · (r, g, b)`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ctm(pub [f64; 9]);

impl Ctm {
    /// The identity.
    pub const IDENTITY: Ctm = Ctm([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    /// The largest component `wl_fixed_t` (24.8) can carry.
    pub const MAX_COMPONENT: f64 = 8_388_607.0;

    /// A diagonal matrix (per-channel gains: dimming, a white point).
    pub const fn diagonal(red: f64, green: f64, blue: f64) -> Ctm {
        Ctm([red, 0.0, 0.0, 0.0, green, 0.0, 0.0, 0.0, blue])
    }

    /// The diagonal of [`whitepoint`](crate::gamma::whitepoint)`(kelvin)`.
    pub fn from_temperature(kelvin: u32) -> Ctm {
        let [red, green, blue] = whitepoint(kelvin);
        Ctm::diagonal(red, green, blue)
    }

    /// `next · self`: this matrix, then `next`.
    pub fn then(self, next: Ctm) -> Ctm {
        let mut product = [0.0; 9];
        for row in 0..3 {
            for column in 0..3 {
                product[row * 3 + column] = (0..3)
                    .map(|k| next.0[row * 3 + k] * self.0[k * 3 + column])
                    .sum();
            }
        }
        Ctm(product)
    }

    /// Whether HyperWM accepts it: every component finite and not
    /// negative.
    pub fn is_valid(&self) -> bool {
        self.0
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0)
    }
}

/// Runs `f` with a `wl_output` wrapper for `output`: the generated wrapper
/// sits on a proxy wrapper of the caller's output, so the caller's
/// dispatcher stays untouched and dropping it never releases the output (a
/// proxy wrapper cannot send a destructor request).
fn with_output<R>(output: &Proxy, f: impl FnOnce(&CcWlOutput) -> R) -> R {
    let wrapper = CcWlOutput::new(output.create_wrapper());
    let result = f(&wrapper);
    if let Some(proxy) = wrapper.proxy() {
        // Marks the wrapper inert, which makes that explicit.
        proxy.destroy();
    }
    result
}

/// Sends buffered requests; a full socket is the event loop's business.
fn flush(conn: &Connection) {
    if let Err(error) = conn.flush()
        && error.kind() != std::io::ErrorKind::WouldBlock
    {
        log::debug!("ctm: flushing the connection failed: {error}");
    }
}

struct Inner {
    conn: Connection,
    manager: std::cell::RefCell<Option<Sp<CcHyperwmCtmControlManagerV1>>>,
    /// Whether HyperWM sent `blocked`: another manager owns the CTMs.
    blocked: Cell<bool>,
}

impl Inner {
    /// Handles `blocked`: another client's manager owns the CTMs, so this
    /// one is destroyed (the protocol asks for it) and every later request
    /// is answered with [`Error::Gone`].
    fn blocked(weak: &Weak<Inner>) {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        log::info!(
            "ctm: HyperWM blocked this CTM manager: another client holds the CTM manager, \
             so no colour matrix can be set until that client releases it"
        );
        inner.blocked.set(true);
        // The destroy request of a blocked manager resets nothing.
        let blocked = inner.manager.borrow_mut().take();
        drop(blocked);
        flush(&inner.conn);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The destroy request resets every output to identity.
        drop(self.manager.get_mut().take());
        flush(&self.conn);
    }
}

/// The CTM manager. Cheap to clone; `!Send`. Dropping the last handle
/// destroys the manager (every output back to identity).
#[derive(Clone)]
pub struct CtmControl {
    inner: Rc<Inner>,
}

impl fmt::Debug for CtmControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtmControl").finish_non_exhaustive()
    }
}

impl CtmControl {
    /// Binds `hyperwm_ctm_control_manager_v1` (`1..=2`) on `conn`. At
    /// version 2 a `blocked` event ends the manager's use (see the module
    /// docs).
    pub fn new(conn: &Connection, globals: &GlobalList) -> Result<CtmControl, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let proxy = globals.bind(&HYPERWM_CTM_CONTROL_MANAGER_V1_INTERFACE, 1..=2)?;
        let manager = CcHyperwmCtmControlManagerV1::new(proxy);
        let inner = Rc::new(Inner {
            conn: conn.clone(),
            manager: std::cell::RefCell::new(None),
            blocked: Cell::new(false),
        });
        let weak = Rc::downgrade(&inner);
        manager.set_blocked(move |_| Inner::blocked(&weak));
        *inner.manager.borrow_mut() = Some(manager);
        Ok(CtmControl { inner })
    }

    /// The manager, or [`Error::Gone`] once the connection is gone or the
    /// compositor blocked the manager (the reason is logged at info when
    /// the event arrives and again at debug by a refused `commit`).
    fn manager(&self) -> Result<Sp<CcHyperwmCtmControlManagerV1>, Error> {
        self.inner
            .manager
            .borrow()
            .clone()
            .filter(|manager| manager.proxy().is_some())
            .ok_or(Error::Gone)
    }

    /// Stores `ctm` for `output` (a `wl_output` proxy of the caller's
    /// connection), effective at the next [`commit`](CtmControl::commit);
    /// [`Error::Invalid`] for a matrix that is not [`Ctm::is_valid`].
    pub fn set(&self, output: &Proxy, ctm: Ctm) -> Result<(), Error> {
        if !ctm.is_valid() {
            return Err(Error::Invalid(
                "a CTM component must be finite and not negative".to_owned(),
            ));
        }
        if ctm.0.iter().any(|value| *value > Ctm::MAX_COMPONENT) {
            return Err(Error::Invalid(format!(
                "a CTM component is larger than {} (wl_fixed_t)",
                Ctm::MAX_COMPONENT
            )));
        }
        if output.class() != WL_OUTPUT_INTERFACE.name {
            return Err(Error::Invalid(format!("{output:?} is not a wl_output")));
        }
        let manager = self.manager()?;
        let m = ctm.0.map(Fixed::from_f64);
        with_output(output, |wl_output| {
            manager.send_set_ctm_for_output(
                wl_output, m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8],
            );
        });
        flush(&self.inner.conn);
        Ok(())
    }

    /// Stores identity for `output`.
    pub fn reset(&self, output: &Proxy) {
        if let Err(error) = self.set(output, Ctm::IDENTITY) {
            log::debug!("ctm: resetting {output:?} failed: {error}");
        }
    }

    /// Applies the stored matrices (identity where none was set).
    pub fn commit(&self) {
        match self.manager() {
            Ok(manager) => {
                manager.send_commit();
                flush(&self.inner.conn);
            }
            Err(error) if self.inner.blocked.get() => {
                log::debug!(
                    "ctm: commit failed: {error} (HyperWM blocked the manager: another client \
                     holds the CTM manager)"
                );
            }
            Err(error) => log::debug!("ctm: commit failed: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_diagonals() {
        assert_eq!(Ctm::IDENTITY, Ctm::diagonal(1.0, 1.0, 1.0));
        assert!(Ctm::IDENTITY.is_valid());
        assert_eq!(
            Ctm::diagonal(0.5, 1.0, 1.0).then(Ctm::diagonal(1.0, 0.5, 1.0)),
            Ctm::diagonal(0.5, 0.5, 1.0)
        );
        let any = Ctm([0.5, 0.25, 0.0, 0.125, 1.0, 2.0, 0.0, 3.0, 0.75]);
        assert_eq!(any.then(Ctm::IDENTITY), any);
        assert_eq!(Ctm::IDENTITY.then(any), any);
    }

    #[test]
    fn then_is_next_times_self() {
        // first: red gets half of green; then: red and green swap.
        let first = Ctm([1.0, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        let swap = Ctm([0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        // swap · first, by hand: rows of swap pick rows of first.
        let expected = Ctm([0.0, 1.0, 0.0, 1.0, 0.5, 0.0, 0.0, 0.0, 1.0]);
        assert_eq!(first.then(swap), expected);
        // The other order, first · swap: columns of first's rows are swapped.
        let reversed = Ctm([0.5, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert_eq!(swap.then(first), reversed);
        // Applied to a colour: out = next · (self · colour).
        let apply = |m: &Ctm, c: [f64; 3]| {
            [
                m.0[0] * c[0] + m.0[1] * c[1] + m.0[2] * c[2],
                m.0[3] * c[0] + m.0[4] * c[1] + m.0[5] * c[2],
                m.0[6] * c[0] + m.0[7] * c[1] + m.0[8] * c[2],
            ]
        };
        let colour = [0.2, 0.4, 0.8];
        assert_eq!(
            apply(&first.then(swap), colour),
            apply(&swap, apply(&first, colour))
        );
    }

    #[test]
    fn validity() {
        assert!(Ctm::diagonal(0.0, 1.0, 100.0).is_valid());
        assert!(!Ctm::diagonal(-0.001, 1.0, 1.0).is_valid());
        assert!(!Ctm::diagonal(f64::NAN, 1.0, 1.0).is_valid());
        assert!(!Ctm::diagonal(1.0, f64::INFINITY, 1.0).is_valid());
        let mut off_diagonal = Ctm::IDENTITY;
        off_diagonal.0[1] = -0.5;
        assert!(!off_diagonal.is_valid());
    }

    #[test]
    fn temperature_matrices_are_the_whitepoint_diagonals() {
        let ctm = Ctm::from_temperature(4000);
        let white = whitepoint(4000);
        assert_eq!(ctm, Ctm::diagonal(white[0], white[1], white[2]));
        assert_eq!(Ctm::from_temperature(6500), Ctm::IDENTITY);
    }
}
