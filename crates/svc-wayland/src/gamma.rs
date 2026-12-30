// Ported from DankMaterialShell v1.5.0-562-g6c54855f (MIT):
//   core/internal/server/wayland/gamma.go (the white point and the ramps)
// See LICENSES/MIT-DankMaterialShell.txt.
//
// PORT: the protocol code is HyperTK's own, written from
//       wlr-gamma-control-unstable-v1.

//! Gamma ramps per output, written from wlr-gamma-control-unstable-v1
//! (version 1). Owner: svc-wayland-control.
//!
//! The colour temperature to white point and ramp is a port of
//! DankMaterialShell's `core/internal/server/wayland/gamma.go`:
//! `illuminantD`, `planckianLocus`,
//! `srgbGamma` (its `pow(1.055·v, 1/γ) − 0.055` form kept), `xyzToSRGB`,
//! `calcWhitepoint`, `GenerateGammaRamp`, `GenerateIdentityRamp`; the values
//! convert to `u16` by truncation as Go's `uint16(float)` does.
//!
//! Protocol behaviour: `get_gamma_control(output)` answers `gamma_size(n)`
//! (then [`GammaState::Ready`]) or `failed` (another client controls the
//! output, as HyperWM allows one per output, `protocols/gamma_control.rs`, or the output cannot do
//! gamma; also later, when the output goes away). `set_gamma(fd)` takes a
//! file with exactly `3 · n` native-endian `u16`s, red then green then blue
//! (a sealed memfd here); a wrong size is refused locally with
//! [`Error::Invalid`]. A `gamma_size` above [`MAX_GAMMA_SIZE`] is refused:
//! the control is destroyed and [`GammaState::Failed`], and
//! [`GammaControl::set`] answers [`Error::Invalid`] naming the size (a ramp
//! that large would only be a broken or hostile compositor's request for
//! memory). Dropping the control sends `destroy`, and the compositor
//! restores the output's original ramps.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;
use hypertk_protocols::GlobalList;
use hypertk_protocols::wayland::{CcWlOutput, WL_OUTPUT_INTERFACE};
use hypertk_protocols::wlr_gamma_control_unstable_v1::{
    CcZwlrGammaControlManagerV1, CcZwlrGammaControlV1, ZWLR_GAMMA_CONTROL_MANAGER_V1_INTERFACE,
};
use hypertk_wayland_client::{Connection, Proxy, Sp};
use rustix::fs::{MemfdFlags, SealFlags};

use crate::error::Error;

/// The largest `gamma_size` taken: 2²⁰ entries per channel (a 6 MiB ramp
/// file). Compositors report the size of the output's hardware table, at
/// most a few thousand entries on most GPUs; the largest DRM `GAMMA_LUT_SIZE`
/// in Linux, Intel's multi-segment table of 262 145 entries, fits.
pub const MAX_GAMMA_SIZE: u32 = 1 << 20;

/// The neutral temperature: [`whitepoint`] is exactly `[1, 1, 1]` there.
pub const NEUTRAL_TEMPERATURE: u32 = 6500;

/// The lowest temperature the Planckian locus formula covers.
const MIN_TEMPERATURE: u32 = 1667;

/// The highest temperature the daylight locus formula covers.
const MAX_TEMPERATURE: u32 = 25000;

/// The CIE daylight locus (`illuminantD`): chromaticity of `temp` kelvin,
/// `None` outside 2500 to 25000 K.
fn illuminant_d(temp: u32) -> Option<(f64, f64)> {
    let t = f64::from(temp);
    let x = if (2500..=7000).contains(&temp) {
        0.244063 + 0.09911e3 / t + 2.9678e6 / (t * t) - 4.6070e9 / (t * t * t)
    } else if temp > 7000 && temp <= MAX_TEMPERATURE {
        0.237040 + 0.24748e3 / t + 1.9018e6 / (t * t) - 2.0064e9 / (t * t * t)
    } else {
        return None;
    };
    let y = -3.0 * (x * x) + 2.870 * x - 0.275;
    Some((x, y))
}

/// The Planckian locus (`planckianLocus`): chromaticity of `temp` kelvin,
/// `None` outside 1667 to 25000 K (the upper bound excluded).
fn planckian_locus(temp: u32) -> Option<(f64, f64)> {
    let t = f64::from(temp);
    if (MIN_TEMPERATURE..=4000).contains(&temp) {
        let x = -0.2661239e9 / (t * t * t) - 0.2343589e6 / (t * t) + 0.8776956e3 / t + 0.179910;
        let y = if temp <= 2222 {
            -1.1064814 * (x * x * x) - 1.34811020 * (x * x) + 2.18555832 * x - 0.20219683
        } else {
            -0.9549476 * (x * x * x) - 1.37418593 * (x * x) + 2.09137015 * x - 0.16748867
        };
        Some((x, y))
    } else if temp > 4000 && temp < MAX_TEMPERATURE {
        let x = -3.0258469e9 / (t * t * t) + 2.1070379e6 / (t * t) + 0.2226347e3 / t + 0.240390;
        let y = 3.0817580 * (x * x * x) - 5.87338670 * (x * x) + 3.75112997 * x - 0.37001483;
        Some((x, y))
    } else {
        None
    }
}

/// `srgbGamma`: the quirky transfer function of DankMaterialShell
/// (`pow(1.055·v, 1/γ) − 0.055`, as written upstream).
fn srgb_gamma(value: f64, gamma: f64) -> f64 {
    if value <= 0.0031308 {
        12.92 * value
    } else {
        (1.055 * value).powf(1.0 / gamma) - 0.055
    }
}

/// `clamp01`: out of range values go to the nearest bound; NaN stays NaN.
fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

/// `xyzToSRGB`.
fn xyz_to_srgb(x: f64, y: f64, z: f64) -> [f64; 3] {
    [
        srgb_gamma(clamp01(3.2404542 * x - 1.5371385 * y - 0.4985314 * z), 2.2),
        srgb_gamma(clamp01(-0.9692660 * x + 1.8760108 * y + 0.0415560 * z), 2.2),
        srgb_gamma(clamp01(0.0556434 * x - 0.2040259 * y + 1.0572252 * z), 2.2),
    ]
}

/// The white point of a colour temperature in kelvin as linear-ish sRGB
/// gains normalised to a maximum of 1 (DankMaterialShell's
/// `calcWhitepoint`: exactly `[1, 1, 1]` at 6500 K; the CIE daylight locus
/// from 4000 K, the Planckian locus below 2500 K (from 1667 K; lower
/// temperatures are clamped there), a cosine blend of both between).
pub fn whitepoint(kelvin: u32) -> [f64; 3] {
    if kelvin == NEUTRAL_TEMPERATURE {
        return [1.0, 1.0, 1.0];
    }
    let (x, y) = if kelvin >= MAX_TEMPERATURE {
        illuminant_d(MAX_TEMPERATURE)
    } else if kelvin >= 4000 {
        illuminant_d(kelvin)
    } else if kelvin >= 2500 {
        match (illuminant_d(kelvin), planckian_locus(kelvin)) {
            (Some((x1, y1)), Some((x2, y2))) => {
                let factor = f64::from(4000 - kelvin) / 1500.0;
                let blend = ((std::f64::consts::PI * factor).cos() + 1.0) / 2.0;
                Some((
                    x1 * blend + x2 * (1.0 - blend),
                    y1 * blend + y2 * (1.0 - blend),
                ))
            }
            _ => None,
        }
    } else {
        planckian_locus(kelvin.max(MIN_TEMPERATURE))
    }
    // Every branch above is inside its formula's range.
    .unwrap_or((0.0, 0.0));
    let z = 1.0 - x - y;
    let mut white = xyz_to_srgb(x, y, z);
    let max = white[0].max(white[1].max(white[2]));
    if max > 0.0 {
        for channel in &mut white {
            *channel /= max;
        }
    }
    white
}

/// One gamma table per channel.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GammaRamp {
    /// Red.
    pub red: Vec<u16>,
    /// Green.
    pub green: Vec<u16>,
    /// Blue.
    pub blue: Vec<u16>,
}

/// The position of entry `index` in a ramp of `size` entries, 0 to 1 (a
/// ramp of one entry is at 0).
fn ramp_position(index: u32, size: u32) -> f64 {
    if size <= 1 {
        0.0
    } else {
        f64::from(index) / f64::from(size - 1)
    }
}

impl GammaRamp {
    /// The identity ramp of `size` entries (`GenerateIdentityRamp`:
    /// `trunc(i / (size − 1) · 65535)`).
    pub fn identity(size: u32) -> GammaRamp {
        let channel: Vec<u16> = (0..size)
            .map(|index| (ramp_position(index, size) * 65535.0) as u16)
            .collect();
        GammaRamp {
            red: channel.clone(),
            green: channel.clone(),
            blue: channel,
        }
    }

    /// The ramp of a colour temperature (`GenerateGammaRamp(size, kelvin,
    /// gamma, 1.0)`).
    pub fn from_temperature(size: u32, kelvin: u32, gamma: f64) -> GammaRamp {
        GammaRamp::with_whitepoint(size, whitepoint(kelvin), gamma, 1.0)
    }

    /// `GenerateGammaRamp` with a white point and contrast: entry `i` of
    /// channel `c` is `trunc(clamp01(pow(v · white[c], 1 / gamma)) · 65535)`
    /// with `v = clamp01((i / (size − 1) − 0.5) · contrast + 0.5)`.
    pub fn with_whitepoint(size: u32, white: [f64; 3], gamma: f64, contrast: f64) -> GammaRamp {
        let channel = |gain: f64| -> Vec<u16> {
            (0..size)
                .map(|index| {
                    let value = clamp01((ramp_position(index, size) - 0.5) * contrast + 0.5);
                    (clamp01((value * gain).powf(1.0 / gamma)) * 65535.0) as u16
                })
                .collect()
        };
        GammaRamp {
            red: channel(white[0]),
            green: channel(white[1]),
            blue: channel(white[2]),
        }
    }

    /// Entries per channel.
    pub fn len(&self) -> usize {
        self.red.len()
    }

    /// Whether the ramp has no entries.
    pub fn is_empty(&self) -> bool {
        self.red.is_empty()
    }

    /// The bytes `set_gamma` sends: red, green, blue, native-endian `u16`s.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes =
            Vec::with_capacity(2 * (self.red.len() + self.green.len() + self.blue.len()));
        for value in self.red.iter().chain(&self.green).chain(&self.blue) {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// Where a gamma control stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GammaState {
    /// Waiting for `gamma_size`.
    Pending,
    /// The output takes ramps of `size` entries.
    Ready {
        /// Entries per channel.
        size: u32,
    },
    /// `failed`: the control is dead (another client has it, or the output
    /// went away).
    Failed,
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
            if !self.list.borrow().iter().any(|(other, _)| *other == id) {
                continue;
            }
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
        log::debug!("gamma: flushing the connection failed: {error}");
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

struct ManagerInner {
    conn: Connection,
    manager: Sp<CcZwlrGammaControlManagerV1>,
}

/// The gamma control manager. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct GammaManager {
    inner: Rc<ManagerInner>,
}

impl fmt::Debug for GammaManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GammaManager").finish_non_exhaustive()
    }
}

impl GammaManager {
    /// Binds `zwlr_gamma_control_manager_v1` (`1`) on `conn`.
    pub fn new(conn: &Connection, globals: &GlobalList) -> Result<GammaManager, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let proxy = globals.bind(&ZWLR_GAMMA_CONTROL_MANAGER_V1_INTERFACE, 1..=1)?;
        Ok(GammaManager {
            inner: Rc::new(ManagerInner {
                conn: conn.clone(),
                manager: CcZwlrGammaControlManagerV1::new(proxy),
            }),
        })
    }

    /// Takes control of `output`'s gamma (a `wl_output` proxy of the
    /// caller's connection).
    ///
    /// A control that cannot be created (the proxy is no `wl_output`, the
    /// connection is gone) is [`GammaState::Failed`] from the start.
    pub fn control(&self, output: &Proxy) -> GammaControl {
        let state = Rc::new(ControlInner {
            conn: self.inner.conn.clone(),
            output: output.clone(),
            state: Cell::new(GammaState::Pending),
            oversized: Cell::new(None),
            subscribers: Subscribers::new(),
            control: RefCell::new(None),
        });
        let proxy = if output.class() == WL_OUTPUT_INTERFACE.name {
            with_output(output, |wl_output| {
                self.inner.manager.send_get_gamma_control(wl_output)
            })
        } else {
            log::warn!("gamma: {output:?} is not a wl_output; no gamma control was requested");
            None
        };
        match proxy {
            Some(proxy) => {
                let control = CcZwlrGammaControlV1::new(proxy);
                let weak = Rc::downgrade(&state);
                control.set_gamma_size(move |_, size| {
                    if size > MAX_GAMMA_SIZE {
                        log::warn!(
                            "gamma: the compositor reported {size} entries per channel, more than \
                             {MAX_GAMMA_SIZE}; the gamma control is not used"
                        );
                        if let Some(inner) = weak.upgrade() {
                            inner.oversized.set(Some(size));
                            let refused = inner.control.borrow_mut().take();
                            drop(refused);
                            flush(&inner.conn);
                        }
                        ControlInner::set_state(&weak, GammaState::Failed);
                        return;
                    }
                    ControlInner::set_state(&weak, GammaState::Ready { size });
                });
                let weak = Rc::downgrade(&state);
                control.set_failed(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        // The protocol wants the dead control destroyed.
                        let dead = inner.control.borrow_mut().take();
                        drop(dead);
                        flush(&inner.conn);
                    }
                    ControlInner::set_state(&weak, GammaState::Failed);
                });
                *state.control.borrow_mut() = Some(control);
                flush(&self.inner.conn);
            }
            None => state.state.set(GammaState::Failed),
        }
        GammaControl { inner: state }
    }
}

struct ControlInner {
    conn: Connection,
    output: Proxy,
    state: Cell<GammaState>,
    /// The `gamma_size` refused for being above [`MAX_GAMMA_SIZE`].
    oversized: Cell<Option<u32>>,
    subscribers: Subscribers<GammaState>,
    control: RefCell<Option<Sp<CcZwlrGammaControlV1>>>,
}

impl ControlInner {
    fn set_state(weak: &Weak<ControlInner>, state: GammaState) {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.state.replace(state) != state {
            inner.subscribers.emit(&state);
        }
    }
}

impl Drop for ControlInner {
    fn drop(&mut self) {
        // Dropping the last handle of the proxy sends `destroy`; the
        // compositor restores the original ramps.
        drop(self.control.get_mut().take());
        flush(&self.conn);
    }
}

/// Control of one output's gamma; dropping it restores the original ramps.
/// `!Send`.
pub struct GammaControl {
    inner: Rc<ControlInner>,
}

impl fmt::Debug for GammaControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GammaControl")
            .field("output", &self.inner.output)
            .field("state", &self.inner.state.get())
            .finish_non_exhaustive()
    }
}

impl GammaControl {
    /// The output.
    pub fn output(&self) -> Proxy {
        self.inner.output.clone()
    }

    /// The state.
    pub fn state(&self) -> GammaState {
        self.inner.state.get()
    }

    /// The ramp size, once ready.
    pub fn size(&self) -> Option<u32> {
        match self.state() {
            GammaState::Ready { size } => Some(size),
            _ => None,
        }
    }

    /// Sets the ramps: [`Error::Invalid`] when `ramp.len()` is not the
    /// size or the compositor's size was refused (above
    /// [`MAX_GAMMA_SIZE`]), [`Error::Failed`] when not ready or failed.
    pub fn set(&self, ramp: &GammaRamp) -> Result<(), Error> {
        let size = match self.state() {
            GammaState::Ready { size } => size,
            GammaState::Pending => {
                return Err(Error::Failed(
                    "the output's gamma size is not known yet".to_owned(),
                ));
            }
            GammaState::Failed if self.inner.oversized.get().is_some() => {
                return Err(Error::Invalid(format!(
                    "the compositor reported a gamma size of {} entries per channel, more than \
                     {MAX_GAMMA_SIZE}",
                    self.inner.oversized.get().unwrap_or_default()
                )));
            }
            GammaState::Failed => {
                return Err(Error::Failed(
                    "the gamma control failed (another client controls the output's gamma, or \
                     the output cannot do gamma)"
                        .to_owned(),
                ));
            }
        };
        let size = size as usize;
        if ramp.red.len() != size || ramp.green.len() != size || ramp.blue.len() != size {
            return Err(Error::Invalid(format!(
                "the output takes {size} entries per channel, the ramp has {}, {} and {}",
                ramp.red.len(),
                ramp.green.len(),
                ramp.blue.len()
            )));
        }
        let control = self.inner.control.borrow().clone().ok_or(Error::Gone)?;
        let bytes = ramp.to_bytes();
        let fd = rustix::fs::memfd_create(
            "hypertk-gamma",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )
        .map_err(std::io::Error::from)?;
        // `pwrite` keeps the file offset at 0, where the compositor reads.
        let mut written = 0;
        while written < bytes.len() {
            match rustix::io::pwrite(&fd, &bytes[written..], written as u64) {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "the gamma file takes no more bytes",
                    )));
                }
                Ok(count) => written += count,
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(Error::Io(error.into())),
            }
        }
        rustix::fs::fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE)
            .map_err(std::io::Error::from)?;
        control.send_set_gamma(fd.as_fd());
        flush(&self.inner.conn);
        Ok(())
    }

    /// Calls `callback` with each new state.
    pub fn subscribe(&self, callback: impl FnMut(&GammaState) + 'static) -> Subscription {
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

    fn assert_white(kelvin: u32, expected: [f64; 3]) {
        let white = whitepoint(kelvin);
        for (channel, (got, want)) in white.iter().zip(expected).enumerate() {
            assert!(
                (got - want).abs() < 1e-6,
                "{kelvin} K channel {channel}: {got} vs {want}"
            );
        }
    }

    #[test]
    fn whitepoints_match_the_published_values() {
        // DankMaterialShell's gamma.go evaluated independently (Python).
        assert_white(6500, [1.0, 1.0, 1.0]);
        assert_white(6000, [1.0, 0.975219, 0.935145]);
        assert_white(4000, [1.0, 0.823415, 0.597612]);
        assert_white(3000, [1.0, 0.697699, 0.388712]);
        assert_white(2500, [1.0, 0.617219, 0.251946]);
        assert_white(1900, [1.0, 0.507777, 0.0]);
        // Clamped to 1667 K.
        assert_white(1000, [1.0, 0.462962, 0.0]);
        assert_eq!(whitepoint(1000), whitepoint(1667));
    }

    #[test]
    fn neutral_temperature_is_exactly_one() {
        assert_eq!(whitepoint(NEUTRAL_TEMPERATURE), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn whitepoints_above_the_daylight_range_are_clamped() {
        assert_eq!(whitepoint(30000), whitepoint(25000));
        assert_eq!(whitepoint(u32::MAX), whitepoint(25000));
    }

    #[test]
    fn identity_ramps() {
        let ramp = GammaRamp::identity(4);
        let expected = vec![0, 21845, 43690, 65535];
        assert_eq!(ramp.red, expected);
        assert_eq!(ramp.green, expected);
        assert_eq!(ramp.blue, expected);
        assert_eq!(ramp.len(), 4);
        assert!(!ramp.is_empty());
        assert!(GammaRamp::identity(0).is_empty());
        assert_eq!(GammaRamp::identity(1).red, vec![0]);
    }

    #[test]
    fn temperature_ramps_match_the_published_values() {
        let ramp = GammaRamp::from_temperature(4, 4000, 1.0);
        assert_eq!(ramp.red, vec![0, 21845, 43690, 65535]);
        assert_eq!(ramp.green, vec![0, 17987, 35974, 53962]);
        assert_eq!(ramp.blue, vec![0, 13054, 26109, 39164]);

        let ramp = GammaRamp::from_temperature(5, 3000, 1.2);
        assert_eq!(ramp.red, vec![0, 20642, 36780, 51565, 65535]);
        assert_eq!(ramp.green, vec![0, 15292, 27248, 38201, 48550]);
        assert_eq!(ramp.blue, vec![0, 9392, 16735, 23462, 29819]);
    }

    #[test]
    fn neutral_temperature_with_unit_gamma_is_the_identity_within_rounding() {
        // `(i / (n - 1) - 0.5) · 1 + 0.5` is not exactly `i / (n - 1)` in
        // floating point, and the truncation shows it by one step at most.
        let ramp = GammaRamp::from_temperature(256, 6500, 1.0);
        let identity = GammaRamp::identity(256);
        for (got, want) in ramp.red.iter().zip(&identity.red) {
            assert!(got.abs_diff(*want) <= 1, "{got} vs {want}");
        }
        assert_eq!((ramp.red[0], ramp.red[255]), (0, 65535));
    }

    #[test]
    fn ramps_start_at_zero_end_high_and_rise() {
        for (size, kelvin, gamma) in [
            (16, 6500, 1.0),
            (16, 4000, 1.0),
            (256, 6500, 1.0),
            (256, 4000, 1.0),
            (64, 5500, 1.2),
        ] {
            let ramp = GammaRamp::from_temperature(size, kelvin, gamma);
            assert_eq!(ramp.len(), size as usize);
            assert_eq!(ramp.green.len(), size as usize);
            assert_eq!(ramp.blue.len(), size as usize);
            assert_eq!((ramp.red[0], ramp.green[0], ramp.blue[0]), (0, 0, 0));
            let last = size as usize - 1;
            assert!(ramp.red[last] > 0 && ramp.green[last] > 0 && ramp.blue[last] > 0);
            for channel in [&ramp.red, &ramp.green, &ramp.blue] {
                assert!(channel.windows(2).all(|pair| pair[0] <= pair[1]));
            }
        }
    }

    #[test]
    fn blue_rises_with_the_temperature() {
        let mut previous = 0.0;
        for kelvin in [3000, 4000, 5000, 6000, 6500] {
            let blue = whitepoint(kelvin)[2];
            assert!(blue >= previous, "{kelvin} K: {blue} < {previous}");
            previous = blue;
        }
        for kelvin in [3000, 4000, 5500, 6500] {
            for channel in whitepoint(kelvin) {
                assert!((0.0..=1.0).contains(&channel));
            }
        }
    }

    #[test]
    fn the_neutral_contrast_matches_the_plain_formula() {
        let white = whitepoint(4000);
        let ramp = GammaRamp::from_temperature(256, 4000, 1.2);
        for (index, value) in ramp.red.iter().enumerate() {
            let want =
                (clamp01((index as f64 / 255.0 * white[0]).powf(1.0 / 1.2)) * 65535.0) as u16;
            assert_eq!(*value, want, "index {index}");
        }
    }

    #[test]
    fn contrast_pivots_at_mid_gray() {
        const SIZE: u32 = 257;
        let mid = (SIZE / 2) as usize;
        for contrast in [0.5, 1.0, 2.0] {
            let ramp = GammaRamp::with_whitepoint(SIZE, [1.0; 3], 1.0, contrast);
            assert_eq!(ramp.red[mid], 32767, "contrast {contrast}");
            assert!(ramp.red.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        let high = GammaRamp::with_whitepoint(SIZE, [1.0; 3], 1.0, 2.0);
        assert_eq!(high.red[(SIZE / 4) as usize], 0);
        assert_eq!(high.red[(SIZE * 3 / 4) as usize], 65535);
        let low = GammaRamp::with_whitepoint(SIZE, [1.0; 3], 1.0, 0.5);
        assert_eq!(low.red[0], 16383);
        assert_eq!(low.red[SIZE as usize - 1], 49151);
    }

    #[test]
    fn bytes_are_red_green_blue_native_endian() {
        let ramp = GammaRamp::identity(4);
        let bytes = ramp.to_bytes();
        assert_eq!(bytes.len(), 24);
        let mut expected = Vec::new();
        for _ in 0..3 {
            for value in [0u16, 21845, 43690, 65535] {
                expected.extend_from_slice(&value.to_ne_bytes());
            }
        }
        assert_eq!(bytes, expected);
        let ramp = GammaRamp {
            red: vec![1],
            green: vec![2],
            blue: vec![3],
        };
        let mut expected = Vec::new();
        for value in [1u16, 2, 3] {
            expected.extend_from_slice(&value.to_ne_bytes());
        }
        assert_eq!(ramp.to_bytes(), expected);
    }
}
