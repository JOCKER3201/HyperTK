// HyperTK porting idiom, no upstream counterpart: the libwacom side of the litest harness.
//
// PORT: upstream compiles its `HAVE_LIBWACOM` test bodies when libwacom is linked. The port reads libwacom's data
// PORT: files at run time, so a test that needs them asks `litest_require_libwacom!()` and is skipped, with a
// PORT: message, on a machine that does not have them (upstream: the body is empty without libwacom).
// PORT: A test can also give the contexts it creates other data directories (`litest_set_libwacom_dirs`), for
// PORT: instance the small fixtures of `tests/fixtures/libwacom`, so that its result does not depend on the machine.

use super::litest::LitestDevice;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::libwacom::{
    WacomBus, WacomDatabase, WacomDevice, libinput_libwacom_set_data_dirs, wacom_lookup_key,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

thread_local! {
    /// The data directories of the contexts this thread creates, `None` for libwacom's own.
    static LIBWACOM_DIRS: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
    /// Udev properties for the devices this thread creates, on top of those of their definition.
    static EXTRA_UDEV_PROPERTIES: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    /// Whether the devices this thread creates have a parent without a `NAME` property.
    static OMIT_UDEV_NAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The directory of the libwacom fixtures of this crate.
pub fn libwacom_fixture_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/libwacom")
        .join(name)
}

/// Makes the contexts that this thread creates from now on read their libwacom data from `dirs` (highest priority
/// first; empty for no data at all). `None` goes back to the data of the machine.
pub fn litest_set_libwacom_dirs(dirs: Option<Vec<PathBuf>>) {
    LIBWACOM_DIRS.with(|d| *d.borrow_mut() = dirs);
}

/// Gives the devices that this thread creates from now on these udev properties as well. Empty for none.
pub fn litest_set_extra_udev_properties(properties: &[(&str, &str)]) {
    EXTRA_UDEV_PROPERTIES.with(|p| {
        *p.borrow_mut() = properties
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
    });
}

/// Makes the devices that this thread creates from now on have a parent that has no `NAME` property.
pub fn litest_omit_udev_name(omit: bool) {
    OMIT_UDEV_NAME.with(|o| o.set(omit));
}

/// Whether `litest_omit_udev_name` is on.
pub fn litest_udev_name_omitted() -> bool {
    OMIT_UDEV_NAME.with(std::cell::Cell::get)
}

/// The extra udev properties of the devices of this thread.
pub fn litest_extra_udev_properties() -> Vec<(String, String)> {
    EXTRA_UDEV_PROPERTIES.with(|p| p.borrow().clone())
}

/// Applies `litest_set_libwacom_dirs` to a new context.
pub fn litest_apply_libwacom_dirs(li: &Libinput) {
    if let Some(dirs) = LIBWACOM_DIRS.with(|d| d.borrow().clone()) {
        libinput_libwacom_set_data_dirs(li, Some(dirs));
    }
}

/// The database that the contexts of this test read.
fn libwacom_database() -> Option<WacomDatabase> {
    match LIBWACOM_DIRS.with(|d| d.borrow().clone()) {
        Some(dirs) => WacomDatabase::load_dir_list(&dirs).db,
        None => WacomDatabase::load_system().db,
    }
}

/// Whether libwacom's data files are installed (or the test gave its contexts some).
pub fn libwacom_data_installed() -> bool {
    libwacom_database().is_some()
}

/// `libwacom_database_new` + `libwacom_new_from_path(db, devnode, WFALLBACK_NONE)` for a litest device: the
/// database, which is `None` without libwacom data, and the device's entry. The device is looked up by the name and
/// `uniq` that its udev properties give, as `libwacom_new_from_path` does.
pub fn libwacom_entry(dev: &LitestDevice) -> (Option<WacomDatabase>, Option<Rc<WacomDevice>>) {
    let Some(db) = libwacom_database() else {
        return (None, None);
    };
    let desc = dev.desc.borrow();
    let entry = WacomBus::from_evdev(desc.get_id_bustype() as u32).and_then(|bus| {
        let (name, uniq) = wacom_lookup_key(&dev.udev_device, desc.get_uniq())?;
        db.find(
            bus,
            desc.get_id_vendor() as u32,
            desc.get_id_product() as u32,
            &name,
            uniq.as_deref(),
        )
    });
    (Some(db), entry)
}
