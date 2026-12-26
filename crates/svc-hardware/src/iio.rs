//! HyperTK, no upstream counterpart: IIO sensors from sysfs, written from
//! the kernel's IIO ABI (`Documentation/ABI/testing/sysfs-bus-iio`:
//! `name`, `in_accel_{x,y,z}_raw`, `in_accel_scale` (or per axis
//! `in_accel_{x,y,z}_scale`), `in_accel_offset`, `in_accel_mount_matrix` or
//! `mount_matrix` ("x1, y1, z1; x2, y2, z2; x3, y3, z3"),
//! `in_illuminance_input`, or `in_illuminance_raw` with `_scale` and
//! `_offset`; value = (raw + offset) · scale). Owner: svc-hardware.
//!
//! - Devices are `<sys>/bus/iio/devices/iio:device*`; an accelerometer is
//!   the first (by name of the directory) with `in_accel_x_raw`, a light
//!   sensor the first with `in_illuminance_input` or `in_illuminance_raw`.
//! - [`Accelerometer::read`] reads the three axes, applies offset and
//!   scale (m/s²), then the mount matrix (rows applied to `(x, y, z)`), so
//!   the result is in the device's frame: x to the right, y up, z out of the
//!   screen, and a device at rest reads +9.8 on the axis pointing up (the
//!   frame Android's sensors use, which [`device_angle`]
//!   expects).
//! - Reading sysfs needs polling: a subscription polls at the interval it
//!   gives (a `Timer` running only while subscribed; the shortest interval
//!   of the subscribers); the accelerometer's subscribers get the
//!   [`Orientation`] from an
//!   [`OrientationFilter`] when it changes, the
//!   light sensor's the lux value when it changes by at least 1 % of the last
//!   reported value and at least 1 lx (the first reading is always reported
//!   to the first subscriber: a reading while nobody is subscribed reports
//!   nothing). Intervals below 10 ms are raised to 10 ms. Every reading, also
//!   [`Accelerometer::read`] and [`LightSensor::read`], feeds the filter and
//!   the subscribers; the scale, offset and raw files are read at every
//!   reading, the mount matrix once at open.
//!   Read errors are logged once and polling goes on.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Subscription, Timer};

use crate::callbacks::Callbacks;
use crate::orientation::{Orientation, OrientationFilter, device_angle};
use crate::roots::Roots;
use crate::sysfs;

/// The shortest polling interval: shorter ones are raised to it (sysfs reads
/// are system calls; nothing here needs more than a hundred a second).
const MIN_INTERVAL: Duration = Duration::from_millis(10);

/// An IIO device as listed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IioDeviceInfo {
    /// The directory (`.../iio:device0`).
    pub dir: PathBuf,
    /// `name`.
    pub name: String,
    /// The `in_*` attribute names, sorted.
    pub channels: Vec<String>,
}

/// The IIO devices, by directory name; an empty list without IIO. The names
/// are ordered by their number (`iio:device2` before `iio:device10`).
pub fn list_iio_devices(roots: &Roots) -> io::Result<Vec<IioDeviceInfo>> {
    let devices = roots.iio_devices();
    let mut list = Vec::new();
    for entry in sysfs::entry_names(&devices)? {
        if !entry.starts_with("iio:device") {
            continue;
        }
        let dir = devices.join(&entry);
        let mut channels: Vec<String> = match sysfs::entry_names(&dir) {
            Ok(names) => names
                .into_iter()
                .filter(|name| name.starts_with("in_"))
                .collect(),
            Err(error) => {
                log::debug!("iio {entry}: cannot list its attributes: {error}");
                continue;
            }
        };
        channels.sort();
        list.push(IioDeviceInfo {
            name: sysfs::read_trimmed(&dir.join("name")).unwrap_or_default(),
            dir,
            channels,
        });
    }
    Ok(list)
}

/// An acceleration in the device's frame, m/s².
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Acceleration {
    /// Towards the right edge.
    pub x: f64,
    /// Towards the top edge.
    pub y: f64,
    /// Out of the screen.
    pub z: f64,
}

/// Polling on a timer that runs only while there are subscribers, at the
/// shortest interval any of them gave.
struct Poll {
    intervals: RefCell<Vec<(u64, Duration)>>,
    next: Cell<u64>,
    running: Cell<Option<Duration>>,
    timer: Timer,
}

impl Poll {
    fn new(tick: impl FnMut() + 'static) -> io::Result<Poll> {
        let event_loop = EventLoop::current().ok_or_else(crate::uevent::no_loop)?;
        Ok(Poll {
            intervals: RefCell::new(Vec::new()),
            next: Cell::new(1),
            running: Cell::new(None),
            timer: Timer::new(&event_loop, tick)?,
        })
    }

    fn add(&self, interval: Duration) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.intervals
            .borrow_mut()
            .push((id, interval.max(MIN_INTERVAL)));
        self.reschedule();
        id
    }

    fn remove(&self, id: u64) {
        self.intervals
            .borrow_mut()
            .retain(|(other, _)| *other != id);
        self.reschedule();
    }

    fn reschedule(&self) {
        let shortest = self
            .intervals
            .borrow()
            .iter()
            .map(|(_, interval)| *interval)
            .min();
        if shortest == self.running.get() {
            return;
        }
        self.running.set(shortest);
        match shortest {
            Some(interval) => self.timer.start_repeating(interval),
            None => self.timer.stop(),
        }
    }
}

/// A mount matrix as the IIO ABI prints it: `x1, y1, z1; x2, y2, z2; x3, y3,
/// z3`.
fn parse_mount_matrix(text: &str) -> Option<[[f64; 3]; 3]> {
    let rows: Vec<&str> = text
        .split(';')
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .collect();
    if rows.len() != 3 {
        return None;
    }
    let mut matrix = [[0.0; 3]; 3];
    for (row, text) in matrix.iter_mut().zip(rows) {
        let cells: Vec<&str> = text.split(',').map(str::trim).collect();
        if cells.len() != 3 {
            return None;
        }
        for (cell, text) in row.iter_mut().zip(cells) {
            *cell = text.parse().ok().filter(|value: &f64| value.is_finite())?;
        }
    }
    Some(matrix)
}

const IDENTITY: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn apply_matrix(matrix: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    let row = |row: &[f64; 3]| row[0] * v[0] + row[1] * v[1] + row[2] * v[2];
    [row(&matrix[0]), row(&matrix[1]), row(&matrix[2])]
}

/// The first existing, readable number among `names` in `dir`.
fn first_number(dir: &Path, names: &[String]) -> io::Result<Option<f64>> {
    for name in names {
        if let Some(value) = sysfs::read_f64_opt(&dir.join(name))? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

struct AccelInner {
    dir: PathBuf,
    name: String,
    mount: [[f64; 3]; 3],
    filter: RefCell<OrientationFilter>,
    callbacks: Rc<Callbacks<Orientation>>,
    poll: Poll,
    error_logged: Cell<bool>,
}

impl AccelInner {
    /// One reading: `(raw + offset) * scale` per axis, then the mount matrix.
    fn read(&self) -> io::Result<Acceleration> {
        let mut axes = [0.0; 3];
        for (value, axis) in axes.iter_mut().zip(["x", "y", "z"]) {
            let raw = sysfs::read_f64(&self.dir.join(format!("in_accel_{axis}_raw")))?;
            let scale = first_number(
                &self.dir,
                &[
                    format!("in_accel_{axis}_scale"),
                    "in_accel_scale".to_owned(),
                ],
            )?
            .unwrap_or(1.0);
            let offset = first_number(
                &self.dir,
                &[
                    format!("in_accel_{axis}_offset"),
                    "in_accel_offset".to_owned(),
                ],
            )?
            .unwrap_or(0.0);
            *value = (raw + offset) * scale;
        }
        let [x, y, z] = apply_matrix(&self.mount, axes);
        Ok(Acceleration { x, y, z })
    }

    /// Reads and feeds the filter; subscribers hear of a change.
    fn sample(&self) -> io::Result<Acceleration> {
        let acceleration = self.read()?;
        let changed = self.filter.borrow_mut().update(device_angle(acceleration));
        if let Some(orientation) = changed {
            self.callbacks.emit(&orientation);
        }
        Ok(acceleration)
    }
}

/// An accelerometer. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Accelerometer {
    inner: Rc<AccelInner>,
}

impl fmt::Debug for Accelerometer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accelerometer")
            .field("name", &self.inner.name)
            .field("dir", &self.inner.dir)
            .finish()
    }
}

impl Accelerometer {
    /// The first accelerometer, if any.
    pub fn find(roots: &Roots) -> io::Result<Option<Accelerometer>> {
        let found = list_iio_devices(roots)?.into_iter().find(|device| {
            device
                .channels
                .iter()
                .any(|channel| channel == "in_accel_x_raw")
        });
        found
            .map(|device| Accelerometer::open(&device.dir))
            .transpose()
    }

    /// The accelerometer in `dir`.
    pub fn open(dir: &Path) -> io::Result<Accelerometer> {
        for axis in ["x", "y", "z"] {
            let raw = dir.join(format!("in_accel_{axis}_raw"));
            if !raw.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "{}: not an accelerometer (no in_accel_{axis}_raw)",
                        dir.display()
                    ),
                ));
            }
        }
        let mount = ["in_accel_mount_matrix", "in_mount_matrix", "mount_matrix"]
            .iter()
            .find_map(|name| sysfs::read_trimmed(&dir.join(name)).ok())
            .and_then(|text| {
                let matrix = parse_mount_matrix(&text);
                if matrix.is_none() {
                    log::warn!("{}: cannot parse the mount matrix {text:?}", dir.display());
                }
                matrix
            })
            .unwrap_or(IDENTITY);
        // The timer's callback finds the sensor through this slot, which is
        // filled once the sensor exists (no strong cycle).
        let slot: Rc<RefCell<Weak<AccelInner>>> = Rc::new(RefCell::new(Weak::new()));
        let tick_slot = slot.clone();
        let poll = Poll::new(move || {
            let inner = tick_slot.borrow().upgrade();
            if let Some(inner) = inner
                && let Err(error) = inner.sample()
                && !inner.error_logged.replace(true)
            {
                log::warn!(
                    "{}: reading the accelerometer failed: {error}",
                    inner.dir.display()
                );
            }
        })?;
        let inner = Rc::new(AccelInner {
            dir: dir.to_owned(),
            name: sysfs::read_trimmed(&dir.join("name")).unwrap_or_default(),
            mount,
            filter: RefCell::new(OrientationFilter::new()),
            callbacks: Callbacks::new(),
            poll,
            error_logged: Cell::new(false),
        });
        *slot.borrow_mut() = Rc::downgrade(&inner);
        Ok(Accelerometer { inner })
    }

    /// `name`.
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    /// The mount matrix (identity without one).
    pub fn mount_matrix(&self) -> [[f64; 3]; 3] {
        self.inner.mount
    }

    /// One reading.
    pub fn read(&self) -> io::Result<Acceleration> {
        self.inner.sample()
    }

    /// The filtered orientation; `None` before the first reading that gave
    /// one.
    pub fn orientation(&self) -> Option<Orientation> {
        self.inner.filter.borrow().current()
    }

    /// Polls every `interval` while subscribed and calls `callback` with
    /// each new orientation.
    pub fn subscribe(
        &self,
        interval: Duration,
        callback: impl FnMut(&Orientation) + 'static,
    ) -> Subscription {
        let id = self.inner.poll.add(interval);
        let weak = Rc::downgrade(&self.inner);
        self.inner.callbacks.subscribe_with(callback, move || {
            if let Some(inner) = weak.upgrade() {
                inner.poll.remove(id);
            }
        })
    }
}

/// Whether `value` is reported after `last` was: the first one always, then
/// a change of at least 1 % of the value last reported and at least 1 lx (the
/// percentage follows the brightness, the lux step keeps a dark room's sensor
/// noise quiet).
fn light_changed(last: Option<f64>, value: f64) -> bool {
    match last {
        None => true,
        Some(last) => (value - last).abs() >= (last.abs() * 0.01).max(1.0),
    }
}

struct LightInner {
    dir: PathBuf,
    last_reported: Cell<Option<f64>>,
    callbacks: Rc<Callbacks<f64>>,
    poll: Poll,
    error_logged: Cell<bool>,
}

impl LightInner {
    fn read(&self) -> io::Result<f64> {
        if let Some(lux) = sysfs::read_f64_opt(&self.dir.join("in_illuminance_input"))? {
            return Ok(lux);
        }
        let raw = sysfs::read_f64(&self.dir.join("in_illuminance_raw"))?;
        let scale = sysfs::read_f64_opt(&self.dir.join("in_illuminance_scale"))?.unwrap_or(1.0);
        let offset = sysfs::read_f64_opt(&self.dir.join("in_illuminance_offset"))?.unwrap_or(0.0);
        Ok((raw + offset) * scale)
    }

    fn sample(&self) -> io::Result<f64> {
        let lux = self.read()?;
        // A reading nobody listens to is no report: the first subscriber
        // still hears the first value.
        if !self.callbacks.is_empty() && light_changed(self.last_reported.get(), lux) {
            self.last_reported.set(Some(lux));
            self.callbacks.emit(&lux);
        }
        Ok(lux)
    }
}

/// An ambient light sensor. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct LightSensor {
    inner: Rc<LightInner>,
}

impl fmt::Debug for LightSensor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LightSensor")
            .field("dir", &self.inner.dir)
            .finish()
    }
}

impl LightSensor {
    /// The first light sensor, if any.
    pub fn find(roots: &Roots) -> io::Result<Option<LightSensor>> {
        let found = list_iio_devices(roots)?.into_iter().find(|device| {
            device
                .channels
                .iter()
                .any(|channel| channel == "in_illuminance_input" || channel == "in_illuminance_raw")
        });
        found
            .map(|device| LightSensor::open(&device.dir))
            .transpose()
    }

    /// The light sensor in `dir`.
    pub fn open(dir: &Path) -> io::Result<LightSensor> {
        if !dir.join("in_illuminance_input").exists() && !dir.join("in_illuminance_raw").exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{}: not a light sensor (no in_illuminance_input or _raw)",
                    dir.display()
                ),
            ));
        }
        let slot: Rc<RefCell<Weak<LightInner>>> = Rc::new(RefCell::new(Weak::new()));
        let tick_slot = slot.clone();
        let poll = Poll::new(move || {
            let inner = tick_slot.borrow().upgrade();
            if let Some(inner) = inner
                && let Err(error) = inner.sample()
                && !inner.error_logged.replace(true)
            {
                log::warn!(
                    "{}: reading the light sensor failed: {error}",
                    inner.dir.display()
                );
            }
        })?;
        let inner = Rc::new(LightInner {
            dir: dir.to_owned(),
            last_reported: Cell::new(None),
            callbacks: Callbacks::new(),
            poll,
            error_logged: Cell::new(false),
        });
        *slot.borrow_mut() = Rc::downgrade(&inner);
        Ok(LightSensor { inner })
    }

    /// One reading in lux.
    pub fn read(&self) -> io::Result<f64> {
        self.inner.sample()
    }

    /// Polls every `interval` while subscribed and calls `callback` with
    /// each new value (module docs).
    pub fn subscribe(
        &self,
        interval: Duration,
        callback: impl FnMut(&f64) + 'static,
    ) -> Subscription {
        let id = self.inner.poll.add(interval);
        let weak = Rc::downgrade(&self.inner);
        self.inner.callbacks.subscribe_with(callback, move || {
            if let Some(inner) = weak.upgrade() {
                inner.poll.remove(id);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_matrices_parse_as_the_abi_prints_them() {
        assert_eq!(
            parse_mount_matrix("0, 1, 0; 1, 0, 0; 0, 0, 1\n"),
            Some([[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]])
        );
        assert_eq!(
            parse_mount_matrix("-1,0,0;0,-0.5,0;0,0,1;"),
            Some([[-1.0, 0.0, 0.0], [0.0, -0.5, 0.0], [0.0, 0.0, 1.0]])
        );
        assert_eq!(parse_mount_matrix("1, 0, 0; 0, 1, 0"), None);
        assert_eq!(parse_mount_matrix("1, 0; 0, 1; 0, 0"), None);
        assert_eq!(parse_mount_matrix("a, b, c; d, e, f; g, h, i"), None);
        assert_eq!(parse_mount_matrix(""), None);
    }

    #[test]
    fn a_matrix_is_applied_to_the_column() {
        let swap_xy = [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(apply_matrix(&swap_xy, [1.0, 2.0, 3.0]), [2.0, 1.0, 3.0]);
        // Rows are the outputs: out_x = 2 * y.
        let rows = [[0.0, 2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        assert_eq!(apply_matrix(&rows, [1.0, 2.0, 3.0]), [4.0, 3.0, 1.0]);
        assert_eq!(apply_matrix(&IDENTITY, [1.0, -2.0, 3.0]), [1.0, -2.0, 3.0]);
    }

    #[test]
    fn small_light_changes_are_not_reported() {
        assert!(light_changed(None, 0.0));
        // Dark: 1 lx is the least step.
        assert!(!light_changed(Some(10.0), 10.9));
        assert!(light_changed(Some(10.0), 11.0));
        assert!(!light_changed(Some(0.0), 0.5));
        assert!(light_changed(Some(0.0), 1.0));
        assert!(!light_changed(Some(0.0), 0.0));
        // Bright: 1 % is the least step, in both directions.
        assert!(!light_changed(Some(5000.0), 5049.0));
        assert!(light_changed(Some(5000.0), 5050.0));
        assert!(light_changed(Some(5000.0), 4950.0));
    }
}
