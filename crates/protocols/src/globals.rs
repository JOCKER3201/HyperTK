// HyperTK, no upstream counterpart: the registry bookkeeping every client
// writes for itself (a list of globals, binding with version negotiation).

//! The globals of a connection: `wl_registry` bookkeeping and binding.

use std::cell::RefCell;
use std::fmt;
use std::io;
use std::ops::RangeInclusive;
use std::rc::Rc;

use hypertk_wayland_client::{Connection, Interface, Proxy};
use hyperwm_utils::memory::Sp;

use crate::wayland;

/// One global the compositor announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalInfo {
    /// The registry name (`wl_registry.global` `name`).
    pub name: u32,
    /// The interface name.
    pub interface: String,
    /// The highest version the compositor offers.
    pub version: u32,
}

/// Why [`GlobalList::bind`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    /// The compositor has no global with this interface.
    Missing(&'static str),
    /// The compositor offers a version below the range asked for.
    Version {
        /// The interface name.
        interface: &'static str,
        /// The version the compositor offers.
        offered: u32,
        /// The lowest version the client accepts.
        minimum: u32,
    },
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::Missing(i) => write!(f, "the compositor has no {i}"),
            BindError::Version {
                interface,
                offered,
                minimum,
            } => {
                write!(
                    f,
                    "the compositor offers {interface} version {offered}, at least {minimum} is needed"
                )
            }
        }
    }
}

impl std::error::Error for BindError {}

type GlobalHandler = Rc<dyn Fn(&GlobalInfo)>;

#[derive(Default)]
struct State {
    globals: Vec<GlobalInfo>,
    on_added: Option<GlobalHandler>,
    on_removed: Option<GlobalHandler>,
}

/// The registry of a connection and the globals it announced so far.
/// `!Send`, like the connection.
pub struct GlobalList {
    registry: Sp<wayland::CcWlRegistry>,
    state: Rc<RefCell<State>>,
}

impl GlobalList {
    /// Creates the registry (on the default queue) and makes a round trip,
    /// so that the initial globals are known when this returns. Later
    /// `global` and `global_remove` events update the list whenever the
    /// default queue is dispatched.
    pub fn new(conn: &Connection) -> io::Result<GlobalList> {
        let display = wayland::CcWlDisplay::new(conn.display().create_wrapper());
        let proxy = display.send_get_registry().ok_or_else(|| {
            conn.get_error()
                .unwrap_or_else(|| io::Error::other("wl_display.get_registry failed"))
        })?;
        let registry = wayland::CcWlRegistry::new(proxy);
        let state = Rc::new(RefCell::new(State::default()));
        let s = state.clone();
        registry.set_global(move |_, name, interface, version| {
            let info = GlobalInfo {
                name,
                interface: interface.to_owned(),
                version,
            };
            s.borrow_mut().globals.push(info.clone());
            let handler = s.borrow().on_added.clone();
            if let Some(h) = handler {
                h(&info);
            }
        });
        let s = state.clone();
        registry.set_global_remove(move |_, name| {
            let removed = {
                let mut st = s.borrow_mut();
                st.globals
                    .iter()
                    .position(|g| g.name == name)
                    .map(|i| st.globals.remove(i))
            };
            let handler = s.borrow().on_removed.clone();
            if let (Some(info), Some(h)) = (removed, handler) {
                h(&info);
            }
        });
        conn.roundtrip()?;
        Ok(GlobalList { registry, state })
    }

    /// The registry wrapper.
    pub fn registry(&self) -> &Sp<wayland::CcWlRegistry> {
        &self.registry
    }

    /// The globals announced and not removed, in announcement order.
    pub fn list(&self) -> Vec<GlobalInfo> {
        self.state.borrow().globals.clone()
    }

    /// The first global with this interface name.
    pub fn find(&self, interface: &str) -> Option<GlobalInfo> {
        self.state
            .borrow()
            .globals
            .iter()
            .find(|g| g.interface == interface)
            .cloned()
    }

    /// Every global with this interface name (outputs, seats).
    pub fn find_all(&self, interface: &str) -> Vec<GlobalInfo> {
        self.state
            .borrow()
            .globals
            .iter()
            .filter(|g| g.interface == interface)
            .cloned()
            .collect()
    }

    /// Binds the first global of `interface` at the highest version in
    /// `versions` that the compositor offers. Wrap the proxy with the
    /// generated type: `CcWlCompositor::new(globals.bind(&WL_COMPOSITOR_INTERFACE, 4..=6)?)`.
    pub fn bind(
        &self,
        interface: &'static Interface,
        versions: RangeInclusive<u32>,
    ) -> Result<Proxy, BindError> {
        let info = self
            .find(interface.name)
            .ok_or(BindError::Missing(interface.name))?;
        self.bind_global(&info, interface, versions)
    }

    /// Binds a specific global (one of several outputs or seats).
    pub fn bind_global(
        &self,
        info: &GlobalInfo,
        interface: &'static Interface,
        versions: RangeInclusive<u32>,
    ) -> Result<Proxy, BindError> {
        let version = info.version.min(*versions.end()).min(interface.version);
        if version < *versions.start() {
            return Err(BindError::Version {
                interface: interface.name,
                offered: info.version,
                minimum: *versions.start(),
            });
        }
        self.registry
            .send_bind(info.name, interface, version)
            .ok_or(BindError::Missing(interface.name))
    }

    /// Called for every global announced after [`GlobalList::new`].
    pub fn set_on_added(&self, f: impl Fn(&GlobalInfo) + 'static) {
        self.state.borrow_mut().on_added = Some(Rc::new(f));
    }

    /// Called for every global removed.
    pub fn set_on_removed(&self, f: impl Fn(&GlobalInfo) + 'static) {
        self.state.borrow_mut().on_removed = Some(Rc::new(f));
    }
}
