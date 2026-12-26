//! HyperTK, no upstream counterpart: fixtures of `tests/focus_client.rs`.
//! Owner: atspi-focus.
//!
//! Two private buses stand in for the session bus and the accessibility
//! bus. On the session bus a fake `org.a11y.Bus` serves `GetAddress` and
//! `org.a11y.Status`; on the accessibility bus a fake registry records
//! `RegisterEvent`/`DeregisterEvent` and a fixture application serves
//! `Accessible`, `Application`, `Text` and `Component` objects and emits the
//! AT-SPI event signals (body `siiva{sv}`). Role and state numbers come from
//! `atspi` 0.29's `Role` and `State`; the extents are whatever the fixture
//! below serves, so the tests compute their expectations from these
//! formulas, not from the code under test.

// Not every helper is used by every test of the binary.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use atspi::State;
use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{OwnedObjectPath, Value};

pub const APP_ROOT: &str = "/org/a11y/atspi/accessible/root";
pub const APP_NAME: &str = "Fixture application";
pub const APP_TOOLKIT: &str = "Fixture toolkit";

/// Runs `future` on the loop, failing after 30 s.
pub fn run<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(30)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

/// Waits until `done` is true (the surrounding `run` bounds the wait).
pub async fn until(done: impl Fn() -> bool) {
    while !done() {
        sleep(Duration::from_millis(5)).await;
    }
}

/// A callback that appends every value to the returned list.
pub fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

/// The calls a fake received, in order.
#[derive(Clone, Default)]
pub struct CallLog(Arc<Mutex<Vec<String>>>);

impl CallLog {
    pub fn push(&self, call: impl Into<String>) {
        self.0.lock().unwrap().push(call.into());
    }

    pub fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    pub fn count_prefix(&self, prefix: &str) -> usize {
        self.all()
            .iter()
            .filter(|call| call.starts_with(prefix))
            .count()
    }
}

// -- the session bus: org.a11y.Bus and org.a11y.Status ------------------------

/// What `org.a11y.Status` holds and was told.
#[derive(Clone, Default)]
pub struct StatusState {
    pub enabled: Arc<AtomicBool>,
    pub screen_reader: Arc<AtomicBool>,
    /// The values `IsEnabled` was set to, in order.
    pub sets: Arc<Mutex<Vec<bool>>>,
}

struct StatusFake(StatusState);

#[zbus::interface(name = "org.a11y.Status")]
impl StatusFake {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        self.0.enabled.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn set_is_enabled(&mut self, value: bool) {
        self.0.sets.lock().unwrap().push(value);
        self.0.enabled.store(value, Ordering::SeqCst);
    }

    #[zbus(property)]
    fn screen_reader_enabled(&self) -> bool {
        self.0.screen_reader.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn set_screen_reader_enabled(&mut self, value: bool) {
        self.0.screen_reader.store(value, Ordering::SeqCst);
    }
}

struct BusFake {
    address: String,
    log: CallLog,
}

#[zbus::interface(name = "org.a11y.Bus")]
impl BusFake {
    fn get_address(&self) -> String {
        self.log.push("GetAddress");
        self.address.clone()
    }
}

// -- the accessibility bus: the registry --------------------------------------

struct RegistryFake {
    log: CallLog,
    refuse: Arc<AtomicBool>,
    /// The `RegisterEvent` call (counted from 1) at which the registry gives
    /// up its name and answers 300 ms later; 0: never.
    leave_at: Arc<AtomicUsize>,
    calls: AtomicUsize,
}

#[zbus::interface(name = "org.a11y.atspi.Registry")]
impl RegistryFake {
    async fn register_event(
        &self,
        event: String,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        self.log.push(format!("RegisterEvent({event})"));
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if call == self.leave_at.load(Ordering::SeqCst) {
            connection
                .release_name("org.a11y.atspi.Registry")
                .await
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            async_io::Timer::after(Duration::from_millis(300)).await;
        }
        if self.refuse.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("registration refused".into()));
        }
        Ok(())
    }

    fn deregister_event(&self, event: String) {
        self.log.push(format!("DeregisterEvent({event})"));
    }
}

// -- the fixture application ----------------------------------------------------

/// What one fixture object is.
#[derive(Clone)]
pub struct Spec {
    pub path: String,
    pub role: u32,
    pub states: Vec<State>,
    /// The interface names `GetInterfaces` answers; `Text` and `Component`
    /// are served only when listed.
    pub interfaces: Vec<&'static str>,
    pub name: String,
    pub caret_offset: i32,
    /// How long `GetState` takes to answer.
    pub state_delay: Duration,
}

impl Spec {
    pub fn new(path: &str, role: u32, states: &[State], interfaces: &[&'static str]) -> Spec {
        Spec {
            path: path.to_owned(),
            role,
            states: states.to_vec(),
            interfaces: interfaces.to_vec(),
            name: format!("object {path}"),
            caret_offset: 0,
            state_delay: Duration::ZERO,
        }
    }
}

pub const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
pub const COMPONENT: &str = "org.a11y.atspi.Component";
pub const TEXT: &str = "org.a11y.atspi.Text";
pub const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";

/// The extents `Component.GetExtents` serves, for any object.
pub const EXTENTS: (i32, i32, i32, i32) = (10, 20, 300, 40);

/// `Text.GetCharacterExtents(offset, SCREEN)`.
pub fn screen_extents(offset: i32) -> (i32, i32, i32, i32) {
    (100 + offset * 10, 200, 2, 16)
}

/// `Text.GetCharacterExtents(offset, WINDOW)`.
pub fn window_extents(offset: i32) -> (i32, i32, i32, i32) {
    (offset * 10, 50, 2, 16)
}

struct Object {
    spec: Mutex<Spec>,
    caret: AtomicI32,
    app_name: Arc<Mutex<String>>,
}

struct AccessibleFake(Arc<Object>);

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl AccessibleFake {
    fn get_role(&self) -> u32 {
        self.0.spec.lock().unwrap().role
    }

    async fn get_state(&self) -> Vec<u32> {
        let (delay, states) = {
            let spec = self.0.spec.lock().unwrap();
            (spec.state_delay, spec.states.clone())
        };
        if !delay.is_zero() {
            async_io::Timer::after(delay).await;
        }
        let bits = states.iter().fold(0u64, |bits, state| bits | *state as u64);
        vec![bits as u32, (bits >> 32) as u32]
    }

    fn get_interfaces(&self) -> Vec<String> {
        self.0
            .spec
            .lock()
            .unwrap()
            .interfaces
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn get_application(&self) -> (String, OwnedObjectPath) {
        (
            self.0.app_name.lock().unwrap().clone(),
            OwnedObjectPath::try_from(APP_ROOT).unwrap(),
        )
    }

    #[zbus(property)]
    fn name(&self) -> String {
        self.0.spec.lock().unwrap().name.clone()
    }
}

struct RootFake;

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl RootFake {
    #[zbus(property)]
    fn name(&self) -> String {
        APP_NAME.to_owned()
    }
}

struct ApplicationFake;

#[zbus::interface(name = "org.a11y.atspi.Application")]
impl ApplicationFake {
    #[zbus(property)]
    fn toolkit_name(&self) -> String {
        APP_TOOLKIT.to_owned()
    }
}

struct TextFake(Arc<Object>);

#[zbus::interface(name = "org.a11y.atspi.Text")]
impl TextFake {
    #[zbus(property)]
    fn caret_offset(&self) -> i32 {
        self.0.caret.load(Ordering::SeqCst)
    }

    fn get_character_extents(&self, offset: i32, coord_type: u32) -> (i32, i32, i32, i32) {
        match coord_type {
            0 => screen_extents(offset),
            _ => window_extents(offset),
        }
    }
}

struct ComponentFake;

#[zbus::interface(name = "org.a11y.atspi.Component")]
impl ComponentFake {
    fn get_extents(&self, _coord_type: u32) -> (i32, i32, i32, i32) {
        EXTENTS
    }
}

/// A fixture application: one connection on the accessibility bus.
pub struct App {
    connection: Connection,
    objects: HashMap<String, Arc<Object>>,
}

impl App {
    /// Serves `specs` on a new connection to `a11y_address`.
    pub fn start(a11y_address: &str, specs: &[Spec]) -> App {
        let app_name = Arc::new(Mutex::new(String::new()));
        let mut builder = Builder::address(a11y_address)
            .unwrap()
            .serve_at(APP_ROOT, RootFake)
            .unwrap()
            .serve_at(APP_ROOT, ApplicationFake)
            .unwrap();
        let mut objects = HashMap::new();
        for spec in specs {
            let object = Arc::new(Object {
                spec: Mutex::new(spec.clone()),
                caret: AtomicI32::new(spec.caret_offset),
                app_name: app_name.clone(),
            });
            builder = builder
                .serve_at(spec.path.as_str(), AccessibleFake(object.clone()))
                .unwrap();
            if spec.interfaces.contains(&COMPONENT) {
                builder = builder.serve_at(spec.path.as_str(), ComponentFake).unwrap();
            }
            if spec.interfaces.contains(&TEXT) {
                builder = builder
                    .serve_at(spec.path.as_str(), TextFake(object.clone()))
                    .unwrap();
            }
            objects.insert(spec.path.clone(), object);
        }
        let connection = builder.build().unwrap();
        *app_name.lock().unwrap() = connection.unique_name().unwrap().to_string();
        App {
            connection,
            objects,
        }
    }

    pub fn unique_name(&self) -> String {
        self.connection.unique_name().unwrap().to_string()
    }

    /// Changes the bus name `GetApplication` answers for every object
    /// (normally the application's unique name; empty: no name).
    pub fn set_application_reference(&self, name: &str) {
        for object in self.objects.values() {
            *object.app_name.lock().unwrap() = name.to_owned();
        }
    }

    /// Changes what `GetRole` answers for `path`.
    pub fn set_role(&self, path: &str, role: u32) {
        self.objects[path].spec.lock().unwrap().role = role;
    }

    /// Changes what `GetState` answers for `path`.
    pub fn set_states(&self, path: &str, states: &[State]) {
        self.objects[path].spec.lock().unwrap().states = states.to_vec();
    }

    /// Changes what `CaretOffset` answers.
    pub fn set_caret(&self, path: &str, offset: i32) {
        self.objects[path].caret.store(offset, Ordering::SeqCst);
    }

    fn emit(&self, path: &str, interface: &str, member: &str, kind: &str, detail1: i32) {
        let properties: HashMap<String, Value<'_>> = HashMap::new();
        self.connection
            .emit_signal(
                None::<&str>,
                path,
                interface,
                member,
                &(kind, detail1, 0i32, Value::from(0i32), properties),
            )
            .unwrap();
    }

    /// `Object.StateChanged("focused", gained)`.
    pub fn emit_focus(&self, path: &str, gained: bool) {
        self.emit(
            path,
            "org.a11y.atspi.Event.Object",
            "StateChanged",
            "focused",
            i32::from(gained),
        );
    }

    /// `Object.StateChanged(state, 1)` for another state.
    pub fn emit_state(&self, path: &str, state: &str) {
        self.emit(
            path,
            "org.a11y.atspi.Event.Object",
            "StateChanged",
            state,
            1,
        );
    }

    /// `Object.TextCaretMoved` (the offset is also set on the object).
    pub fn emit_caret(&self, path: &str, offset: i32) {
        self.set_caret(path, offset);
        self.emit(
            path,
            "org.a11y.atspi.Event.Object",
            "TextCaretMoved",
            "",
            offset,
        );
    }

    /// `Window.Deactivate`.
    pub fn emit_deactivate(&self, path: &str) {
        self.emit(path, "org.a11y.atspi.Event.Window", "Deactivate", "", 0);
    }
}

// -- the whole stage ----------------------------------------------------------------

/// The two buses and the fakes on them.
pub struct World {
    pub session: PrivateBus,
    pub a11y: Option<PrivateBus>,
    pub status: StatusState,
    pub session_log: CallLog,
    pub registry_log: CallLog,
    pub refuse: Arc<AtomicBool>,
    /// See `RegistryFake::leave_at`.
    pub registry_leave_at: Arc<AtomicUsize>,
    session_fake: Option<Connection>,
    registry_fake: Option<Connection>,
}

impl World {
    /// Starts both buses; `None` (after "skipped: ...") without a
    /// `dbus-daemon`. Nothing is served yet.
    pub fn start(tag: &str) -> Option<World> {
        let session = PrivateBus::start(&format!("{tag}s"))?;
        let a11y = PrivateBus::start(&format!("{tag}a"))?;
        Some(World {
            session,
            a11y: Some(a11y),
            status: StatusState::default(),
            session_log: CallLog::default(),
            registry_log: CallLog::default(),
            refuse: Arc::new(AtomicBool::new(false)),
            registry_leave_at: Arc::new(AtomicUsize::new(0)),
            session_fake: None,
            registry_fake: None,
        })
    }

    pub fn a11y_address(&self) -> String {
        self.a11y
            .as_ref()
            .expect("the bus is running")
            .address()
            .to_owned()
    }

    /// Serves `org.a11y.Bus` and `org.a11y.Status` on the session bus.
    pub fn serve_session(&mut self, enabled: bool) {
        let address = self.a11y_address();
        self.serve_session_at(enabled, &address);
    }

    /// Serves `org.a11y.Bus` (its `GetAddress` answering `address`) and
    /// `org.a11y.Status` on the session bus.
    pub fn serve_session_at(&mut self, enabled: bool, address: &str) {
        self.status.enabled.store(enabled, Ordering::SeqCst);
        let connection = Builder::address(self.session.address())
            .unwrap()
            .name("org.a11y.Bus")
            .unwrap()
            .serve_at(
                "/org/a11y/bus",
                BusFake {
                    address: address.to_owned(),
                    log: self.session_log.clone(),
                },
            )
            .unwrap()
            .serve_at("/org/a11y/bus", StatusFake(self.status.clone()))
            .unwrap()
            .build()
            .unwrap();
        self.session_fake = Some(connection);
    }

    /// Serves the registry on the accessibility bus.
    pub fn serve_registry(&mut self) {
        let connection = Builder::address(self.a11y_address().as_str())
            .unwrap()
            .name("org.a11y.atspi.Registry")
            .unwrap()
            .serve_at(
                "/org/a11y/atspi/registry",
                RegistryFake {
                    log: self.registry_log.clone(),
                    refuse: self.refuse.clone(),
                    leave_at: self.registry_leave_at.clone(),
                    calls: AtomicUsize::new(0),
                },
            )
            .unwrap()
            .build()
            .unwrap();
        self.registry_fake = Some(connection);
    }

    /// The registry's connection closes.
    pub fn close_registry(&mut self) {
        self.registry_fake = None;
    }

    /// Kills the accessibility bus.
    pub fn kill_a11y_bus(&mut self) {
        self.a11y = None;
    }

    /// A fixture application on the accessibility bus.
    pub fn app(&self, specs: &[Spec]) -> App {
        App::start(&self.a11y_address(), specs)
    }

    /// A connection to the session bus on the test's loop.
    pub async fn session_bus(&self) -> hypertk_dbus::Bus {
        self.session.connect().await.unwrap()
    }
}
