//! HyperTK, no upstream counterpart: the outputs' colour descriptions,
//! written from color-management-v1 (version 2: `wp_color_manager_v1`,
//! `wp_color_management_output_v1`, `wp_image_description_v1`,
//! `wp_image_description_info_v1`). Owner: svc-wayland-capture.
//!
//! `hypertk::Screens` carries no colour description, so this module does:
//! for a `wl_output`, `get_output` gives a `wp_color_management_output_v1`;
//! its `get_image_description` gives a description that becomes `ready`
//! (version 1) or `ready2` (version 2, a 64-bit identity) or `failed`;
//! `get_information` on a ready description streams the info events
//! (`icc_file`, `primaries`, `primaries_named`, `tf_power`, `tf_named`,
//! `luminances`, `target_primaries`, `target_luminance`, `target_max_cll`,
//! `target_max_fall`) until `done`, which completes one
//! [`ImageDescription`]. `image_description_changed` on the output object
//! starts the sequence again; the new description replaces the old one when
//! its `done` arrives, then subscribers run. Values convert exactly as the
//! protocol states (chromaticities ÷ 1 000 000, the power exponent ÷ 10 000,
//! `min_lum` ÷ 10 000 cd/m², `max_lum` and `reference_lum` in cd/m²). An
//! ICC file is read from its fd (at most 32 MiB, `icc_size` bytes).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;
use hypertk_protocols::{GlobalList, color_management_v1 as cm, wayland};
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::error::Error;

/// `wp_color_manager_v1.primaries`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NamedPrimaries {
    /// 1.
    Srgb,
    /// 2.
    PalM,
    /// 3.
    Pal,
    /// 4.
    Ntsc,
    /// 5.
    GenericFilm,
    /// 6.
    Bt2020,
    /// 7.
    Cie1931Xyz,
    /// 8.
    DciP3,
    /// 9.
    DisplayP3,
    /// 10.
    AdobeRgb,
}

impl NamedPrimaries {
    /// From the protocol value.
    pub fn from_raw(value: u32) -> Option<NamedPrimaries> {
        Some(match value {
            1 => NamedPrimaries::Srgb,
            2 => NamedPrimaries::PalM,
            3 => NamedPrimaries::Pal,
            4 => NamedPrimaries::Ntsc,
            5 => NamedPrimaries::GenericFilm,
            6 => NamedPrimaries::Bt2020,
            7 => NamedPrimaries::Cie1931Xyz,
            8 => NamedPrimaries::DciP3,
            9 => NamedPrimaries::DisplayP3,
            10 => NamedPrimaries::AdobeRgb,
            _ => return None,
        })
    }
}

/// `wp_color_manager_v1.transfer_function`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NamedTransfer {
    /// 1.
    Bt1886,
    /// 2.
    Gamma22,
    /// 3.
    Gamma28,
    /// 4.
    St240,
    /// 5.
    ExtLinear,
    /// 6.
    Log100,
    /// 7.
    Log316,
    /// 8.
    Xvycc,
    /// 9 (deprecated in version 2).
    Srgb,
    /// 10 (deprecated in version 2).
    ExtSrgb,
    /// 11: SMPTE ST 2084 (PQ).
    St2084Pq,
    /// 12.
    St428,
    /// 13: ARIB STD-B67 (HLG).
    Hlg,
    /// 14 (version 2).
    CompoundPower24,
}

impl NamedTransfer {
    /// From the protocol value.
    pub fn from_raw(value: u32) -> Option<NamedTransfer> {
        Some(match value {
            1 => NamedTransfer::Bt1886,
            2 => NamedTransfer::Gamma22,
            3 => NamedTransfer::Gamma28,
            4 => NamedTransfer::St240,
            5 => NamedTransfer::ExtLinear,
            6 => NamedTransfer::Log100,
            7 => NamedTransfer::Log316,
            8 => NamedTransfer::Xvycc,
            9 => NamedTransfer::Srgb,
            10 => NamedTransfer::ExtSrgb,
            11 => NamedTransfer::St2084Pq,
            12 => NamedTransfer::St428,
            13 => NamedTransfer::Hlg,
            14 => NamedTransfer::CompoundPower24,
            _ => return None,
        })
    }
}

/// A transfer function.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TransferFunction {
    /// A named one (`tf_named`).
    Named(NamedTransfer),
    /// A pure power curve with this exponent (`tf_power` ÷ 10 000).
    Power(f64),
}

/// CIE 1931 xy chromaticities of the primaries and the white point.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Chromaticities {
    /// Red (x, y).
    pub red: (f64, f64),
    /// Green.
    pub green: (f64, f64),
    /// Blue.
    pub blue: (f64, f64),
    /// White.
    pub white: (f64, f64),
}

/// Luminances in cd/m².
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Luminances {
    /// Minimum.
    pub min: f64,
    /// Maximum.
    pub max: f64,
    /// Reference white.
    pub reference: f64,
}

/// One complete image description of an output.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ImageDescription {
    /// `ready` (version 1) or `ready2`'s 64-bit identity: equal identities
    /// are the same description.
    pub identity: u64,
    /// The ICC profile, when the description is ICC-based.
    pub icc_profile: Option<Vec<u8>>,
    /// `primaries`.
    pub primaries: Option<Chromaticities>,
    /// `primaries_named`.
    pub named_primaries: Option<NamedPrimaries>,
    /// `tf_named` or `tf_power`.
    pub transfer_function: Option<TransferFunction>,
    /// `luminances`.
    pub luminances: Option<Luminances>,
    /// `target_primaries` (the mastering display's).
    pub target_primaries: Option<Chromaticities>,
    /// `target_luminance` (min, max) in cd/m².
    pub target_luminance: Option<(f64, f64)>,
    /// `target_max_cll` in cd/m².
    pub target_max_cll: Option<u32>,
    /// `target_max_fall` in cd/m².
    pub target_max_fall: Option<u32>,
}

impl ImageDescription {
    /// Whether the transfer function is PQ or HLG.
    pub fn is_hdr(&self) -> bool {
        matches!(
            self.transfer_function,
            Some(TransferFunction::Named(
                NamedTransfer::St2084Pq | NamedTransfer::Hlg
            ))
        )
    }
}

/// The colour manager of a connection. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct OutputColors {
    inner: Rc<Sp<cm::CcWpColorManagerV1>>,
}

impl fmt::Debug for OutputColors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputColors")
            .field("version", &self.version())
            .finish_non_exhaustive()
    }
}

impl OutputColors {
    /// Binds `wp_color_manager_v1` (`1..=2`) on `conn`.
    pub fn new(conn: &Connection, globals: &GlobalList) -> Result<OutputColors, Error> {
        let _ = conn;
        let manager =
            cm::CcWpColorManagerV1::new(globals.bind(&cm::WP_COLOR_MANAGER_V1_INTERFACE, 1..=2)?);
        Ok(OutputColors {
            inner: Rc::new(manager),
        })
    }

    /// The bound version.
    pub fn version(&self) -> u32 {
        self.inner.version()
    }

    /// Follows the description of `output` (a `wl_output` proxy of the
    /// caller's connection).
    pub fn watch(&self, output: &Proxy) -> Result<OutputColor, Error> {
        if output.is_destroyed() {
            return Err(Error::Gone);
        }
        // A wrapper names the caller's wl_output without taking over its
        // events.
        let wrapper = wayland::CcWlOutput::new(output.create_wrapper());
        let cm_output = self.inner.send_get_output(&wrapper);
        // The wrapper only names the output: dropping it sends nothing.
        if let Some(proxy) = wrapper.proxy() {
            proxy.destroy();
        }
        let cm_output = cm::CcWpColorManagementOutputV1::new(cm_output.ok_or(Error::Gone)?);
        let inner = Rc::new(OutputColorInner {
            output: output.clone(),
            cm_output,
            description: RefCell::new(None),
            request: RefCell::new(None),
            generation: Cell::new(0),
            next_subscription: Cell::new(1),
            callbacks: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&inner);
        inner.cm_output.set_image_description_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                request_description(&inner);
            }
        });
        request_description(&inner);
        Ok(OutputColor { inner })
    }
}

type DescriptionCallback = Rc<RefCell<dyn FnMut(&ImageDescription)>>;

/// The description object of a request in flight and its info object.
struct Request {
    description: Sp<cm::CcWpImageDescriptionV1>,
    info: Option<Sp<cm::CcWpImageDescriptionInfoV1>>,
}

struct OutputColorInner {
    output: Proxy,
    cm_output: Sp<cm::CcWpColorManagementOutputV1>,
    description: RefCell<Option<ImageDescription>>,
    request: RefCell<Option<Request>>,
    /// Bumped per request; answers of older requests are ignored.
    generation: Cell<u64>,
    next_subscription: Cell<u64>,
    callbacks: RefCell<Vec<(u64, DescriptionCallback)>>,
}

impl Drop for OutputColorInner {
    fn drop(&mut self) {
        if let Some(request) = self.request.borrow_mut().take() {
            request.description.send_destroy();
        }
        self.cm_output.send_destroy();
    }
}

/// The description of one output, kept current; dropping it destroys the
/// protocol objects. `!Send`.
pub struct OutputColor {
    inner: Rc<OutputColorInner>,
}

impl fmt::Debug for OutputColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputColor")
            .field("output", &self.inner.output)
            .field("description", &self.inner.description.borrow())
            .finish()
    }
}

/// Largest ICC profile read (the protocol's limit).
const MAX_ICC_SIZE: u32 = 32 * 1024 * 1024;

/// Reads `size` bytes of an ICC file from offset 0.
fn read_icc(fd: &OwnedFd, size: u32) -> Option<Vec<u8>> {
    if size == 0 || size > MAX_ICC_SIZE {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    let mut done = 0usize;
    while done < data.len() {
        match rustix::io::pread(fd, &mut data[done..], done as u64) {
            Ok(0) => return None,
            Ok(n) => done += n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                log::debug!("reading an output's ICC profile failed: {e}");
                return None;
            }
        }
    }
    Some(data)
}

/// Chromaticities from the protocol's millionths.
fn chromaticities(values: [i32; 8]) -> Chromaticities {
    let v = |i: usize| f64::from(values[i]) / 1_000_000.0;
    Chromaticities {
        red: (v(0), v(1)),
        green: (v(2), v(3)),
        blue: (v(4), v(5)),
        white: (v(6), v(7)),
    }
}

/// Starts (or restarts) the description sequence of an output.
fn request_description(inner: &Rc<OutputColorInner>) {
    if let Some(old) = inner.request.borrow_mut().take() {
        old.description.send_destroy();
    }
    let generation = inner.generation.get() + 1;
    inner.generation.set(generation);
    let Some(proxy) = inner.cm_output.send_get_image_description() else {
        return;
    };
    let description = cm::CcWpImageDescriptionV1::new(proxy);
    let weak = Rc::downgrade(inner);
    description.set_ready(move |_, identity| {
        if let Some(inner) = weak.upgrade() {
            description_ready(&inner, generation, u64::from(identity));
        }
    });
    let weak = Rc::downgrade(inner);
    description.set_ready2(move |_, hi, lo| {
        if let Some(inner) = weak.upgrade() {
            description_ready(&inner, generation, (u64::from(hi) << 32) | u64::from(lo));
        }
    });
    let weak = Rc::downgrade(inner);
    description.set_failed(move |_, cause, message| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.generation.get() != generation {
            return;
        }
        log::debug!(
            "the image description of {:?} failed ({}): {message}",
            inner.output,
            cause.0
        );
        if let Some(request) = inner.request.borrow_mut().take() {
            request.description.send_destroy();
        }
        *inner.description.borrow_mut() = None;
    });
    *inner.request.borrow_mut() = Some(Request {
        description,
        info: None,
    });
}

/// The description is ready: asks for its information.
fn description_ready(inner: &Rc<OutputColorInner>, generation: u64, identity: u64) {
    if inner.generation.get() != generation {
        return;
    }
    let info_proxy = {
        let request = inner.request.borrow();
        let Some(request) = request.as_ref() else {
            return;
        };
        request.description.send_get_information()
    };
    let Some(info_proxy) = info_proxy else {
        return;
    };
    let info = cm::CcWpImageDescriptionInfoV1::new(info_proxy);
    let collected = Rc::new(RefCell::new(ImageDescription {
        identity,
        ..ImageDescription::default()
    }));
    let c = collected.clone();
    info.set_icc_file(move |_, fd, size| {
        c.borrow_mut().icc_profile = read_icc(&fd, size);
    });
    let c = collected.clone();
    info.set_primaries(move |_, rx, ry, gx, gy, bx, by, wx, wy| {
        c.borrow_mut().primaries = Some(chromaticities([rx, ry, gx, gy, bx, by, wx, wy]));
    });
    let c = collected.clone();
    info.set_primaries_named(move |_, primaries| {
        c.borrow_mut().named_primaries = NamedPrimaries::from_raw(primaries.0);
    });
    let c = collected.clone();
    info.set_tf_power(move |_, eexp| {
        c.borrow_mut().transfer_function =
            Some(TransferFunction::Power(f64::from(eexp) / 10_000.0));
    });
    let c = collected.clone();
    info.set_tf_named(move |_, tf| {
        c.borrow_mut().transfer_function =
            NamedTransfer::from_raw(tf.0).map(TransferFunction::Named);
    });
    let c = collected.clone();
    info.set_luminances(move |_, min, max, reference| {
        c.borrow_mut().luminances = Some(Luminances {
            min: f64::from(min) / 10_000.0,
            max: f64::from(max),
            reference: f64::from(reference),
        });
    });
    let c = collected.clone();
    info.set_target_primaries(move |_, rx, ry, gx, gy, bx, by, wx, wy| {
        c.borrow_mut().target_primaries = Some(chromaticities([rx, ry, gx, gy, bx, by, wx, wy]));
    });
    let c = collected.clone();
    info.set_target_luminance(move |_, min, max| {
        c.borrow_mut().target_luminance = Some((f64::from(min) / 10_000.0, f64::from(max)));
    });
    let c = collected.clone();
    info.set_target_max_cll(move |_, value| c.borrow_mut().target_max_cll = Some(value));
    let c = collected.clone();
    info.set_target_max_fall(move |_, value| c.borrow_mut().target_max_fall = Some(value));
    let weak: Weak<OutputColorInner> = Rc::downgrade(inner);
    info.set_done(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.generation.get() != generation {
            return;
        }
        if let Some(request) = inner.request.borrow_mut().take() {
            // The info object is destroyed by its `done`.
            request.description.send_destroy();
        }
        let description = collected.borrow().clone();
        *inner.description.borrow_mut() = Some(description.clone());
        let callbacks: Vec<(u64, DescriptionCallback)> = inner.callbacks.borrow().clone();
        for (id, callback) in callbacks {
            let present = inner
                .callbacks
                .borrow()
                .iter()
                .any(|(other, _)| *other == id);
            if !present {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(&description);
            }
        }
    });
    if let Some(request) = inner.request.borrow_mut().as_mut() {
        request.info = Some(info);
    }
}

impl OutputColor {
    /// The output.
    pub fn output(&self) -> Proxy {
        self.inner.output.clone()
    }

    /// The latest complete description; `None` before the first `done` or
    /// after `failed`.
    pub fn description(&self) -> Option<ImageDescription> {
        self.inner.description.borrow().clone()
    }

    /// Calls `callback` with each new complete description.
    pub fn subscribe(&self, callback: impl FnMut(&ImageDescription) + 'static) -> Subscription {
        let id = self.inner.next_subscription.get();
        self.inner.next_subscription.set(id + 1);
        let callback: DescriptionCallback = Rc::new(RefCell::new(callback));
        self.inner.callbacks.borrow_mut().push((id, callback));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                let removed = {
                    let mut callbacks = inner.callbacks.borrow_mut();
                    callbacks
                        .iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| callbacks.remove(index))
                };
                drop(removed);
            }
        })
    }
}
