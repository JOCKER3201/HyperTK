//! HyperTK, no upstream counterpart: the private AT-SPI environment and the
//! scenario shared by the integration tests of `hypertk-a11y`.
//!
//! The tests run in a process of their own with a private session bus; the
//! AT-SPI bus is either the installed `at-spi-bus-launcher` with its registry
//! daemon (`atspi_system`) or a stand-in served with zbus (`atspi_stub`). The
//! test acts as an assistive technology: it reads the application's tree over
//! D-Bus and invokes actions.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hypertk_a11y::{
    Action, ActionRequest, Actions, Adapter, AdapterEvent, AdapterOptions, NodeDesc, NodeId, Role,
    States, TextContent, TextSelection, TreeUpdate,
};
use hypertk_core::geom::Rect;
use hypertk_core::testing::ShortTempDir;
use hypertk_core::{EventLoop, sleep};
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, Proxy};

/// How long one wait may take.
const WAIT: Duration = Duration::from_secs(15);

/// The watchdog's bound for a whole test.
const WATCHDOG: Duration = Duration::from_secs(60);

/// The registry's well-known name and root object on the AT-SPI bus.
const REGISTRY_NAME: &str = "org.a11y.atspi.Registry";
const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";

/// Process groups of the children, killed by the watchdog (a guard cannot
/// run when the process aborts).
static GROUPS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

fn kill_groups() {
    let groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
    for &pid in groups.iter() {
        if let Some(pid) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

/// Kills the child's whole process group (the daemons it started) and reaps
/// the child on drop.
pub struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.0.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.0.wait();
    }
}

/// Starts `program` in a process group of its own with exactly `env`.
fn spawn(program: &Path, args: &[String], env: &[(&str, String)], piped: bool) -> ChildGuard {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(key, value)| (*key, value.as_str())))
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command.stdout(if piped { Stdio::piped() } else { Stdio::null() });
    let child = command
        .spawn()
        .unwrap_or_else(|error| panic!("cannot start {}: {error}", program.display()));
    GROUPS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(child.id() as i32);
    ChildGuard(child)
}

/// The first of `candidates` that exists, else `name` in `PATH`.
fn find_program(name: &str, candidates: &[&str]) -> Option<PathBuf> {
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Which AT-SPI services the test runs against.
#[allow(dead_code, reason = "each test binary uses one of the modes")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// The installed bus launcher and registry daemon.
    System,
    /// Stand-ins served by the test.
    Stub,
}

/// What a running environment offers to the scenario.
struct Services {
    /// A connection to the private session bus.
    session: Connection,
    /// A connection to the AT-SPI bus, as an assistive technology.
    atspi: Connection,
    /// Stand-in services stay up as long as their connections.
    _stubs: Vec<Connection>,
}

/// `org.a11y.Bus` of the stand-in launcher.
struct BusStub {
    address: String,
}

#[zbus::interface(name = "org.a11y.Bus")]
impl BusStub {
    fn get_address(&self) -> String {
        self.address.clone()
    }
}

/// `org.a11y.Status` of the stand-in launcher.
struct StatusStub {
    enabled: bool,
    screen_reader: bool,
}

#[zbus::interface(name = "org.a11y.Status")]
impl StatusStub {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[zbus(property)]
    fn set_is_enabled(&mut self, value: bool) {
        self.enabled = value;
    }

    #[zbus(property)]
    fn screen_reader_enabled(&self) -> bool {
        self.screen_reader
    }

    #[zbus(property)]
    fn set_screen_reader_enabled(&mut self, value: bool) {
        self.screen_reader = value;
    }
}

/// The applications that embedded themselves in the stand-in registry.
#[derive(Clone, Default)]
struct Plugs(Arc<Mutex<Vec<(String, OwnedObjectPath)>>>);

/// `org.a11y.atspi.Socket` of the stand-in registry.
struct SocketStub(Plugs);

#[zbus::interface(name = "org.a11y.atspi.Socket")]
impl SocketStub {
    fn embed(
        &self,
        #[zbus(connection)] connection: &Connection,
        plug: (String, OwnedObjectPath),
    ) -> (String, OwnedObjectPath) {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(plug);
        // References on the AT-SPI bus carry unique names.
        (
            connection.unique_name().unwrap().to_string(),
            OwnedObjectPath::try_from(ROOT_PATH).unwrap(),
        )
    }
}

/// The registry's root accessible: the desktop, with the embedded
/// applications as children.
struct RegistryRoot(Plugs);

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl RegistryRoot {
    async fn get_children(
        &self,
        #[zbus(connection)] connection: &Connection,
    ) -> Vec<(String, OwnedObjectPath)> {
        let plugs = self
            .0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The real registry forgets applications that left the bus.
        let dbus = zbus::fdo::DBusProxy::new(connection).await.unwrap();
        let mut alive = Vec::new();
        for plug in plugs {
            let name = zbus::names::BusName::try_from(plug.0.as_str()).unwrap();
            if dbus.name_has_owner(name).await.unwrap_or(false) {
                alive.push(plug);
            }
        }
        alive
    }
}

fn private_bus_config(socket: &Path) -> String {
    format!(
        "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
         \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
         <busconfig>\n\
         <type>session</type>\n\
         <listen>unix:path={}</listen>\n\
         <auth>EXTERNAL</auth>\n\
         <policy context=\"default\">\n\
         <allow send_destination=\"*\" eavesdrop=\"true\"/>\n\
         <allow eavesdrop=\"true\"/>\n\
         <allow own=\"*\"/>\n\
         </policy>\n\
         </busconfig>\n",
        socket.display()
    )
}

/// Runs the scenario in `mode`; prints "skipped" and returns when a program
/// the mode needs is missing.
pub fn run(mode: Mode) {
    let Some(dbus_daemon) = find_program("dbus-daemon", &[]) else {
        println!("skipped: dbus-daemon is not installed");
        return;
    };
    let launcher = if mode == Mode::System {
        let launcher = find_program(
            "at-spi-bus-launcher",
            &[
                "/usr/libexec/at-spi-bus-launcher",
                "/usr/lib/at-spi-bus-launcher",
                "/usr/libexec/at-spi2-core/at-spi-bus-launcher",
                "/usr/lib/at-spi2-core/at-spi-bus-launcher",
            ],
        );
        let registry = find_program(
            "at-spi2-registryd",
            &[
                "/usr/libexec/at-spi2-registryd",
                "/usr/lib/at-spi2-registryd",
                "/usr/libexec/at-spi2-core/at-spi2-registryd",
                "/usr/lib/at-spi2-core/at-spi2-registryd",
            ],
        );
        match (launcher, registry) {
            (Some(launcher), Some(_)) => Some(launcher),
            _ => {
                println!("skipped: at-spi-bus-launcher and at-spi2-registryd are not installed");
                return;
            }
        }
    } else {
        None
    };

    let path = std::env::var("PATH").unwrap_or_default();
    let run_dir = ShortTempDir::new("a11y").expect("a private directory under /tmp");
    let xdg = run_dir.path().join("xdg");
    let home = run_dir.path().join("home");
    for dir in [&xdg, &home] {
        std::fs::create_dir(dir).unwrap();
    }

    // The private session bus, before any thread of this process exists.
    let socket = run_dir.path().join("bus");
    let config = run_dir.path().join("bus.conf");
    std::fs::write(&config, private_bus_config(&socket)).unwrap();
    let mut daemon = spawn(
        &dbus_daemon,
        &[
            format!("--config-file={}", config.display()),
            "--nofork".to_owned(),
            "--print-address".to_owned(),
        ],
        &[("PATH", path.clone())],
        true,
    );
    let mut address = String::new();
    BufReader::new(daemon.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim().to_owned();
    assert!(
        address.starts_with("unix:"),
        "dbus-daemon printed '{address}'"
    );

    // The environment of this process: nothing of the user's session.
    let keys: Vec<_> = std::env::vars_os().map(|(key, _)| key).collect();
    for key in keys {
        if key != "PATH" {
            // SAFETY: the process has only this thread so far.
            unsafe { std::env::remove_var(key) };
        }
    }
    // SAFETY: as above.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &xdg);
        std::env::set_var("HOME", &home);
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address);
    }

    let child_env = [
        ("PATH", path),
        ("XDG_RUNTIME_DIR", xdg.display().to_string()),
        ("HOME", home.display().to_string()),
        ("DBUS_SESSION_BUS_ADDRESS", address.clone()),
    ];
    // The launcher starts the AT-SPI bus and (on demand) the registry daemon.
    let _launcher = launcher.map(|launcher| {
        spawn(
            &launcher,
            &["--launch-immediately".to_owned()],
            &child_env,
            false,
        )
    });

    // The loop is created after the children: its signal mask is inherited.
    let event_loop = EventLoop::new().unwrap();
    std::thread::spawn(|| {
        std::thread::sleep(WATCHDOG);
        eprintln!("watchdog: the test hangs");
        kill_groups();
        std::process::abort();
    });

    let result = event_loop.block_on(async {
        let services = start_services(mode, &address).await;
        scenario(&services, &event_loop).await;
    });
    result.expect("the event loop was interrupted");
    drop(daemon);
    println!("test passed ({mode:?})");
}

/// Waits for `probe` to return a value.
async fn eventually<T, F, Fut>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe().await {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50)).await;
    }
}

async fn connect(address: &str) -> Connection {
    zbus::connection::Builder::address(address)
        .unwrap()
        .build()
        .await
        .unwrap_or_else(|error| panic!("cannot connect to {address}: {error}"))
}

async fn proxy(
    connection: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
) -> Proxy<'static> {
    Proxy::new(
        connection,
        destination.to_owned(),
        path.to_owned(),
        interface.to_owned(),
    )
    .await
    .unwrap()
}

async fn start_services(mode: Mode, session_address: &str) -> Services {
    let mut stubs = Vec::new();
    let session = connect(session_address).await;
    let atspi_address = match mode {
        Mode::Stub => {
            let launcher = zbus::connection::Builder::address(session_address)
                .unwrap()
                .name("org.a11y.Bus")
                .unwrap()
                .serve_at(
                    "/org/a11y/bus",
                    BusStub {
                        address: session_address.to_owned(),
                    },
                )
                .unwrap()
                .serve_at(
                    "/org/a11y/bus",
                    StatusStub {
                        enabled: true,
                        screen_reader: false,
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();
            let plugs = Plugs::default();
            let registry = zbus::connection::Builder::address(session_address)
                .unwrap()
                .name(REGISTRY_NAME)
                .unwrap()
                .serve_at(ROOT_PATH, SocketStub(plugs.clone()))
                .unwrap()
                .serve_at(ROOT_PATH, RegistryRoot(plugs))
                .unwrap()
                .build()
                .await
                .unwrap();
            stubs.push(launcher);
            stubs.push(registry);
            session_address.to_owned()
        }
        Mode::System => {
            let bus = eventually("the bus launcher", || {
                let session = session.clone();
                async move {
                    let bus =
                        proxy(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus").await;
                    bus.call::<_, _, String>("GetAddress", &()).await.ok()
                }
            })
            .await;
            // The assistive technology is switched on, as a desktop does.
            let services = Services {
                session: session.clone(),
                atspi: session.clone(),
                _stubs: Vec::new(),
            };
            services.set_enabled(true).await;
            bus
        }
    };
    Services {
        session,
        atspi: connect(&atspi_address).await,
        _stubs: stubs,
    }
}

impl Services {
    /// Switches the accessibility status of the session (`org.a11y.Status`).
    async fn set_enabled(&self, enabled: bool) {
        let properties = proxy(
            &self.session,
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.freedesktop.DBus.Properties",
        )
        .await;
        properties
            .call::<_, _, ()>(
                "Set",
                &("org.a11y.Status", "IsEnabled", Value::from(enabled)),
            )
            .await
            .expect("setting IsEnabled");
    }

    async fn accessible(&self, destination: &str, path: &str) -> Proxy<'static> {
        proxy(&self.atspi, destination, path, "org.a11y.atspi.Accessible").await
    }

    /// The children of an accessible object as (bus name, path).
    async fn children(&self, object: &(String, String)) -> Option<Vec<(String, String)>> {
        let accessible = self.accessible(&object.0, &object.1).await;
        let children = accessible
            .call::<_, _, Vec<(String, OwnedObjectPath)>>("GetChildren", &())
            .await
            .ok()?;
        Some(
            children
                .into_iter()
                .map(|(name, path)| (name, path.to_string()))
                .collect(),
        )
    }

    async fn name(&self, object: &(String, String)) -> String {
        let accessible = self.accessible(&object.0, &object.1).await;
        accessible.get_property::<String>("Name").await.unwrap()
    }

    async fn role(&self, object: &(String, String)) -> u32 {
        let accessible = self.accessible(&object.0, &object.1).await;
        accessible.call::<_, _, u32>("GetRole", &()).await.unwrap()
    }

    /// Whether the AT-SPI state number `state` is set.
    async fn has_state(&self, object: &(String, String), state: u32) -> bool {
        let accessible = self.accessible(&object.0, &object.1).await;
        let words = accessible
            .call::<_, _, Vec<u32>>("GetState", &())
            .await
            .unwrap();
        words
            .get((state / 32) as usize)
            .is_some_and(|word| word & (1 << (state % 32)) != 0)
    }

    /// The application that embedded itself in the registry.
    async fn application(&self) -> (String, String) {
        let registry = (REGISTRY_NAME.to_owned(), ROOT_PATH.to_owned());
        eventually("the application in the registry", || async {
            self.children(&registry).await.and_then(
                |mut apps| {
                    if apps.len() == 1 { apps.pop() } else { None }
                },
            )
        })
        .await
    }

    /// The window nodes of the application.
    async fn windows(&self, application: &(String, String)) -> Vec<(String, String)> {
        self.children(application).await.unwrap_or_default()
    }

    /// (name, role) of each of `object`'s children.
    async fn describe_children(&self, object: &(String, String)) -> Vec<(String, u32)> {
        let mut result = Vec::new();
        for child in self.children(object).await.unwrap_or_default() {
            result.push((self.name(&child).await, self.role(&child).await));
        }
        result
    }
}

// AT-SPI role numbers (atspi-constants, `AtspiRole`).
const ROLE_FRAME: u32 = 23;
const ROLE_LABEL: u32 = 29;
const ROLE_PANEL: u32 = 39;
const ROLE_PUSH_BUTTON: u32 = 43;
const ROLE_TOGGLE_BUTTON: u32 = 62;
const ROLE_ENTRY: u32 = 79;
// AT-SPI state numbers (`AtspiStateType`).
const STATE_FOCUSABLE: u32 = 11;
const STATE_FOCUSED: u32 = 12;
const STATE_PRESSED: u32 = 20;

fn node(role: Role, name: &str) -> NodeDesc {
    NodeDesc {
        role,
        name: name.to_owned(),
        ..NodeDesc::default()
    }
}

/// Ids of the test tree.
const WINDOW: NodeId = NodeId(1);
const BUTTON: NodeId = NodeId(2);
const LABEL: NodeId = NodeId(3);
const TOOLS: NodeId = NodeId(4);
const MUTE: NodeId = NodeId(5);
const FIELD: NodeId = NodeId(6);
const LOOSE: NodeId = NodeId(7);
const INNER: NodeId = NodeId(8);

/// "héllo wörld": é and ö take two bytes.
const FIELD_TEXT: &str = "h\u{e9}llo w\u{f6}rld";

fn label(text: &str) -> NodeDesc {
    node(Role::Label, text)
}

fn full_tree(label_text: &str) -> TreeUpdate {
    let mut window = node(Role::Window, "Test window");
    window.children = vec![BUTTON, LABEL, TOOLS, FIELD, LOOSE];
    window.bounds = Rect::new(0.0, 0.0, 400.0, 300.0);

    let mut button = node(Role::Button, "OK");
    button.actions = Actions::CLICK;
    button.states = States::FOCUSABLE;
    button.bounds = Rect::new(10.0, 10.0, 80.0, 24.0);

    let mut tools = node(Role::Group, "Tools");
    tools.children = vec![MUTE];

    let mut mute = node(Role::ToggleButton, "Mute");
    mute.states = States::PRESSED;
    mute.actions = Actions::CLICK;

    let mut field = node(Role::TextInput, "Name");
    field.states = States::FOCUSABLE;
    field.actions = Actions::SET_VALUE | Actions::SET_TEXT_SELECTION;
    field.text = Some(TextContent {
        text: FIELD_TEXT.to_owned(),
        selection: Some(TextSelection {
            anchor: 1,
            focus: 8,
        }),
    });

    // An unnamed group is a generic container: AT-SPI hides it and shows
    // its children in its place.
    let mut loose = node(Role::Group, "");
    loose.children = vec![INNER];
    let inner = node(Role::Button, "Inner");

    TreeUpdate {
        nodes: vec![
            (WINDOW, window),
            (BUTTON, button),
            (LABEL, label(label_text)),
            (TOOLS, tools),
            (MUTE, mute),
            (FIELD, field),
            (LOOSE, loose),
            (INNER, inner),
        ],
        root: Some(WINDOW),
        focus: BUTTON,
    }
}

/// The next event of the adapter.
async fn next_event(events: &Rc<RefCell<VecDeque<AdapterEvent>>>) -> AdapterEvent {
    eventually("an adapter event", || {
        let events = events.clone();
        async move { events.borrow_mut().pop_front() }
    })
    .await
}

async fn scenario(services: &Services, event_loop: &EventLoop) {
    let events: Rc<RefCell<VecDeque<AdapterEvent>>> = Rc::default();
    let adapter = Adapter::new(
        event_loop,
        AdapterOptions {
            app_name: "hypertk-a11y-test".to_owned(),
            window_title: "Fallback title".to_owned(),
        },
        {
            let events = events.clone();
            move |event| events.borrow_mut().push_back(event)
        },
    )
    .unwrap();

    // Nothing was dispatched yet: the adapter is inactive and builds nothing.
    let built = Cell::new(false);
    adapter.update(|_| {
        built.set(true);
        full_tree("Hello")
    });
    assert!(!built.get(), "update built a tree before the activation");
    assert!(!adapter.is_active());
    assert!(!adapter.needs_full_tree());

    // Activation: the first update must be a full tree.
    assert_eq!(next_event(&events).await, AdapterEvent::Activated);
    assert!(adapter.is_active());
    assert!(adapter.needs_full_tree());
    adapter.update(|full| {
        assert!(full, "the first update is full");
        full_tree("Hello")
    });
    assert!(!adapter.needs_full_tree());
    adapter.set_window_focused(true);

    // The application, its toolkit and the window.
    let application = services.application().await;
    let app_proxy = proxy(
        &services.atspi,
        &application.0,
        &application.1,
        "org.a11y.atspi.Application",
    )
    .await;
    eventually("the toolkit name", || async {
        let name = app_proxy.get_property::<String>("ToolkitName").await.ok()?;
        (name == "HyperTK").then_some(())
    })
    .await;
    let window = eventually("the window", || async {
        let windows = services.windows(&application).await;
        (windows.len() == 1).then(|| windows[0].clone())
    })
    .await;
    assert_eq!(services.name(&window).await, "Test window");
    assert_eq!(services.role(&window).await, ROLE_FRAME);

    // Roles and names of the children, in order.
    let described = eventually("the children", || async {
        let children = services.describe_children(&window).await;
        (children.len() == 5).then_some(children)
    })
    .await;
    assert_eq!(
        described,
        vec![
            ("OK".to_owned(), ROLE_PUSH_BUTTON),
            ("Hello".to_owned(), ROLE_LABEL),
            ("Tools".to_owned(), ROLE_PANEL),
            ("Name".to_owned(), ROLE_ENTRY),
            ("Inner".to_owned(), ROLE_PUSH_BUTTON),
        ]
    );
    let children = services.children(&window).await.unwrap();
    let (button, tools, field) = (&children[0], &children[2], &children[3]);
    let mute = services.children(tools).await.unwrap().remove(0);
    assert_eq!(services.name(&mute).await, "Mute");
    assert_eq!(services.role(&mute).await, ROLE_TOGGLE_BUTTON);
    assert!(services.has_state(&mute, STATE_PRESSED).await);
    assert!(services.has_state(button, STATE_FOCUSABLE).await);
    assert!(
        services.has_state(button, STATE_FOCUSED).await,
        "the focused node"
    );
    assert!(!services.has_state(&mute, STATE_FOCUSED).await);

    // The text field: text, caret and selection in characters.
    let text = proxy(&services.atspi, &field.0, &field.1, "org.a11y.atspi.Text").await;
    assert_eq!(
        text.call::<_, _, String>("GetText", &(0i32, -1i32))
            .await
            .unwrap(),
        FIELD_TEXT
    );
    assert_eq!(
        text.get_property::<i32>("CharacterCount").await.unwrap(),
        11
    );
    assert_eq!(text.get_property::<i32>("CaretOffset").await.unwrap(), 7);
    assert_eq!(
        text.call::<_, _, i32>("GetNSelections", &()).await.unwrap(),
        1
    );
    assert_eq!(
        text.call::<_, _, (i32, i32)>("GetSelection", &0i32)
            .await
            .unwrap(),
        (1, 7)
    );

    // A click from the assistive technology reaches the owner.
    let action = proxy(
        &services.atspi,
        &button.0,
        &button.1,
        "org.a11y.atspi.Action",
    )
    .await;
    assert_eq!(action.get_property::<i32>("NActions").await.unwrap(), 1);
    assert!(action.call::<_, _, bool>("DoAction", &0i32).await.unwrap());
    assert_eq!(
        next_event(&events).await,
        AdapterEvent::Action(ActionRequest {
            target: BUTTON,
            action: Action::Click
        })
    );

    // A caret move reaches the owner as a selection in bytes ("hél" is 4).
    assert!(
        text.call::<_, _, bool>("SetCaretOffset", &3i32)
            .await
            .unwrap()
    );
    assert_eq!(
        next_event(&events).await,
        AdapterEvent::Action(ActionRequest {
            target: FIELD,
            action: Action::SetTextSelection(TextSelection {
                anchor: 4,
                focus: 4
            })
        })
    );

    // A partial update renames the label.
    adapter.update(|full| {
        assert!(!full);
        TreeUpdate {
            nodes: vec![(LABEL, label("Goodbye"))],
            root: None,
            focus: BUTTON,
        }
    });
    eventually("the new name", || async {
        let label = services.children(&window).await?.into_iter().nth(1)?;
        (services.name(&label).await == "Goodbye").then_some(())
    })
    .await;

    // An update that does not fit the tree is refused; a full tree is
    // asked for and restores everything.
    adapter.update(|full| {
        assert!(!full);
        let mut window = node(Role::Window, "Test window");
        window.children = vec![BUTTON, NodeId(99)];
        TreeUpdate {
            nodes: vec![(WINDOW, window)],
            root: None,
            focus: BUTTON,
        }
    });
    assert!(adapter.needs_full_tree());
    assert_eq!(next_event(&events).await, AdapterEvent::Activated);
    adapter.update(|full| {
        assert!(full);
        full_tree("Again")
    });
    eventually("the restored tree", || async {
        let label = services.children(&window).await?.into_iter().nth(1)?;
        (services.name(&label).await == "Again").then_some(())
    })
    .await;

    // No assistive technology: no events, no builds; then a full tree again.
    services.set_enabled(false).await;
    assert_eq!(next_event(&events).await, AdapterEvent::Deactivated);
    assert!(!adapter.is_active());
    adapter.update(|_| {
        built.set(true);
        full_tree("never")
    });
    assert!(!built.get(), "update built a tree while deactivated");
    services.set_enabled(true).await;
    assert_eq!(next_event(&events).await, AdapterEvent::Activated);
    assert!(adapter.needs_full_tree());
    adapter.update(|full| {
        assert!(full);
        let mut tree = full_tree("Back");
        // The second tree is smaller: the group and the field are gone.
        tree.nodes
            .retain(|(id, _)| [WINDOW, BUTTON, LABEL].contains(id));
        tree.nodes[0].1.children = vec![BUTTON, LABEL];
        tree
    });
    adapter.set_window_focused(true);
    // The application registered again on a new connection.
    let application = services.application().await;
    eventually("the smaller tree", || async {
        let window = services.windows(&application).await.into_iter().next()?;
        let children = services.describe_children(&window).await;
        (children
            == vec![
                ("OK".to_owned(), ROLE_PUSH_BUTTON),
                ("Back".to_owned(), ROLE_LABEL),
            ])
        .then_some(())
    })
    .await;

    // Dropping the adapter removes the window.
    drop(adapter);
    eventually("the window to go", || async {
        services
            .windows(&application)
            .await
            .is_empty()
            .then_some(())
    })
    .await;
}
