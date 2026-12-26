// HyperTK, no upstream counterpart: a test compositor for the window
// protocols.
//
// HyperWM's server core on a thread over a socketpair, announcing the
// globals a test asks for: wl_compositor, wl_seat, zwlr_layer_shell_v1,
// xdg_wm_base, ext_session_lock_manager_v1, xdg_activation_v1, wl_output
// with zxdg_output_manager_v1. Every request is logged as a line; roles get
// their first configure on the surface's first commit, with the values a
// test sets. Tests run closures on the server thread (`TestServer::run`) to
// send events or add and remove outputs. A watchdog aborts hangs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hypertk_protocols::ext_session_lock_v1::{
    EXT_SESSION_LOCK_MANAGER_V1_INTERFACE, EXT_SESSION_LOCK_SURFACE_V1_INTERFACE,
    EXT_SESSION_LOCK_V1_INTERFACE,
};
use hypertk_protocols::wayland;
use hypertk_protocols::wlr_layer_shell_unstable_v1::{
    ZWLR_LAYER_SHELL_V1_INTERFACE, ZWLR_LAYER_SURFACE_V1_INTERFACE,
};
use hypertk_protocols::xdg_activation_v1::{
    XDG_ACTIVATION_TOKEN_V1_INTERFACE, XDG_ACTIVATION_V1_INTERFACE,
};
use hypertk_protocols::xdg_output_unstable_v1::{
    ZXDG_OUTPUT_MANAGER_V1_INTERFACE, ZXDG_OUTPUT_V1_INTERFACE,
};
use hypertk_protocols::xdg_shell::{
    XDG_POPUP_INTERFACE, XDG_POSITIONER_INTERFACE, XDG_SURFACE_INTERFACE, XDG_TOPLEVEL_INTERFACE,
    XDG_WM_BASE_INTERFACE,
};
use hypertk_wayland_client::{Connection, RawArgument};
use hyperwm_wayland_server::{Client, Display, Global, Resource};

pub(crate) type Log = Arc<Mutex<Vec<String>>>;

/// An output the server announces.
#[derive(Clone, Debug)]
pub(crate) struct OutputSpec {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) make: &'static str,
    pub(crate) model: &'static str,
    pub(crate) physical_mm: (i32, i32),
    pub(crate) transform: i32,
    pub(crate) mode: (i32, i32, i32),
    pub(crate) scale: i32,
    pub(crate) logical_position: (i32, i32),
    pub(crate) logical_size: (i32, i32),
}

/// The globals of a test server.
#[derive(Clone, Debug, Default)]
pub(crate) struct ServerConfig {
    pub(crate) layer_shell: bool,
    pub(crate) xdg_wm_base: bool,
    pub(crate) seat: bool,
    pub(crate) lock_manager: bool,
    pub(crate) activation: bool,
    /// zxdg_output_manager_v1's version (0: not offered).
    pub(crate) xdg_output_version: u32,
    pub(crate) outputs: Vec<OutputSpec>,
    /// The first configure of a popup (x, y, width, height).
    pub(crate) popup_configure: (i32, i32, i32, i32),
    /// The first configure of a toplevel (width, height, states).
    pub(crate) toplevel_configure: (i32, i32, Vec<u32>),
    /// The size of every lock surface's configure.
    pub(crate) lock_surface_size: (u32, u32),
}

/// What a surface became.
#[derive(Clone)]
enum Role {
    Layer(Resource),
    Popup {
        xdg_surface: Resource,
        popup: Resource,
    },
    Toplevel {
        xdg_surface: Resource,
        toplevel: Resource,
    },
}

/// The server's state, on the server thread.
pub(crate) struct Ctx {
    pub(crate) display: Display,
    log: Log,
    config: ServerConfig,
    serial: Cell<u32>,
    /// Surface id → role.
    roles: RefCell<HashMap<u32, Role>>,
    /// Surfaces that got their first configure.
    configured: RefCell<Vec<u32>>,
    /// xdg_surface id → surface id.
    xdg_surfaces: RefCell<HashMap<u32, u32>>,
    /// Named objects for commands (`popup`, `toplevel`, `lock`, ...).
    pub(crate) objects: RefCell<HashMap<String, Resource>>,
    outputs: RefCell<Vec<(&'static str, Global)>>,
    specs: RefCell<Vec<OutputSpec>>,
    globals: RefCell<Vec<Global>>,
}

impl Ctx {
    pub(crate) fn log(&self, line: impl Into<String>) {
        self.log.lock().expect("log").push(line.into());
    }

    pub(crate) fn next_serial(&self) -> u32 {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        serial
    }

    pub(crate) fn object(&self, name: &str) -> Resource {
        self.objects
            .borrow()
            .get(name)
            .cloned()
            .unwrap_or_else(|| panic!("no server object {name}"))
    }

    fn keep(&self, name: impl Into<String>, resource: &Resource) {
        self.objects
            .borrow_mut()
            .insert(name.into(), resource.clone());
    }

    /// Announces an output.
    pub(crate) fn add_output(this: &Rc<Ctx>, spec: OutputSpec) {
        let name = spec.name;
        this.specs.borrow_mut().push(spec.clone());
        let ctx = this.clone();
        let global = Global::create(
            &this.display,
            &wayland::WL_OUTPUT_INTERFACE,
            4,
            move |client, version, id| {
                let output = Resource::create(client, &wayland::WL_OUTPUT_INTERFACE, version, id)
                    .expect("output");
                output.set_user_data(Some(Box::new(spec.name)));
                let ctx2 = ctx.clone();
                output.set_dispatcher(move |resource, opcode, _args| {
                    if opcode == 0 {
                        ctx2.log(format!("output {name} release"));
                        resource.destroy();
                    }
                });
                send_output_events(&output, &spec);
                ctx.keep(format!("output:{name}"), &output);
            },
        )
        .expect("output global");
        this.outputs.borrow_mut().push((name, global));
    }

    /// Withdraws an output's global.
    pub(crate) fn remove_output(&self, name: &str) {
        let outputs = self.outputs.borrow();
        let Some((_, global)) = outputs.iter().find(|(n, _)| *n == name) else {
            panic!("no output {name}");
        };
        global.remove();
    }
}

fn send_output_events(output: &Resource, spec: &OutputSpec) {
    output.post_event(
        0,
        vec![
            RawArgument::Int(spec.logical_position.0),
            RawArgument::Int(spec.logical_position.1),
            RawArgument::Int(spec.physical_mm.0),
            RawArgument::Int(spec.physical_mm.1),
            RawArgument::Int(0),
            RawArgument::Str(Some(spec.make.into())),
            RawArgument::Str(Some(spec.model.into())),
            RawArgument::Int(spec.transform),
        ],
    );
    // current | preferred
    output.post_event(
        1,
        vec![
            RawArgument::Uint(3),
            RawArgument::Int(spec.mode.0),
            RawArgument::Int(spec.mode.1),
            RawArgument::Int(spec.mode.2),
        ],
    );
    if output.version() >= 2 {
        output.post_event(3, vec![RawArgument::Int(spec.scale)]);
    }
    if output.version() >= 4 {
        output.post_event(4, vec![RawArgument::Str(Some(spec.name.into()))]);
        output.post_event(5, vec![RawArgument::Str(Some(spec.description.into()))]);
    }
    if output.version() >= 2 {
        output.post_event(2, vec![]);
    }
}

fn new_resource(
    resource: &Resource,
    interface: &'static hyperwm_wayland_server::Interface,
    id: u32,
) -> Resource {
    let client: Client = resource.client().expect("client");
    Resource::create(&client, interface, resource.version(), id).expect("resource")
}

fn object_id(resource: Option<Resource>) -> String {
    resource.map_or_else(|| "none".to_owned(), |r| r.id().to_string())
}

fn setup_compositor(ctx: &Rc<Ctx>) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &wayland::WL_COMPOSITOR_INTERFACE,
        6,
        move |client, version, id| {
            let compositor =
                Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
            let ctx = ctx2.clone();
            compositor.set_dispatcher(move |resource, opcode, mut args| {
                let id = args.new_id();
                match opcode {
                    0 => {
                        let surface = new_resource(resource, &wayland::WL_SURFACE_INTERFACE, id);
                        let ctx = ctx.clone();
                        surface.set_dispatcher(move |resource, opcode, _args| match opcode {
                            0 => {
                                ctx.log(format!("surface {} destroy", resource.id()));
                                resource.destroy();
                            }
                            6 => {
                                ctx.log(format!("surface {} commit", resource.id()));
                                first_configure(&ctx, resource.id());
                            }
                            _ => {}
                        });
                    }
                    1 => {
                        let region = new_resource(resource, &wayland::WL_REGION_INTERFACE, id);
                        region.set_dispatcher(|resource, opcode, _| {
                            if opcode == 0 {
                                resource.destroy();
                            }
                        });
                    }
                    _ => {}
                }
            });
        },
    )
    .expect("compositor global");
    ctx.globals.borrow_mut().push(global);
}

/// Sends a role's first configure on its surface's first commit.
fn first_configure(ctx: &Rc<Ctx>, surface: u32) {
    if ctx.configured.borrow().contains(&surface) {
        return;
    }
    let role = ctx.roles.borrow().get(&surface).cloned();
    let Some(role) = role else {
        return;
    };
    ctx.configured.borrow_mut().push(surface);
    let serial = ctx.next_serial();
    match role {
        Role::Layer(layer) => {
            layer.post_event(
                0,
                vec![
                    RawArgument::Uint(serial),
                    RawArgument::Uint(0),
                    RawArgument::Uint(0),
                ],
            );
        }
        Role::Popup { xdg_surface, popup } => {
            let (x, y, w, h) = ctx.config.popup_configure;
            popup.post_event(
                0,
                vec![
                    RawArgument::Int(x),
                    RawArgument::Int(y),
                    RawArgument::Int(w),
                    RawArgument::Int(h),
                ],
            );
            xdg_surface.post_event(0, vec![RawArgument::Uint(serial)]);
        }
        Role::Toplevel {
            xdg_surface,
            toplevel,
        } => {
            let (w, h, states) = ctx.config.toplevel_configure.clone();
            let array: Vec<u8> = states.iter().flat_map(|s| s.to_ne_bytes()).collect();
            toplevel.post_event(
                0,
                vec![
                    RawArgument::Int(w),
                    RawArgument::Int(h),
                    RawArgument::Array(array),
                ],
            );
            xdg_surface.post_event(0, vec![RawArgument::Uint(serial)]);
        }
    }
}

fn setup_layer_shell(ctx: &Rc<Ctx>) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &ZWLR_LAYER_SHELL_V1_INTERFACE,
        5,
        move |client, version, id| {
            let shell = Resource::create(client, &ZWLR_LAYER_SHELL_V1_INTERFACE, version, id)
                .expect("layer shell");
            let ctx = ctx2.clone();
            shell.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                let id = args.new_id();
                let surface = args.object().expect("surface");
                let _output = args.object();
                let _layer = args.uint();
                let namespace = args.string().unwrap_or_default();
                ctx.log(format!("get_layer_surface {namespace}"));
                let layer = new_resource(resource, &ZWLR_LAYER_SURFACE_V1_INTERFACE, id);
                ctx.roles
                    .borrow_mut()
                    .insert(surface.id(), Role::Layer(layer.clone()));
                let ctx = ctx.clone();
                layer.set_dispatcher(move |resource, opcode, mut args| match opcode {
                    5 => {
                        let popup = args.object();
                        ctx.log(format!("layer get_popup {}", object_id(popup)));
                    }
                    6 => ctx.log(format!("layer ack_configure {}", args.uint())),
                    7 => {
                        ctx.log("layer destroy");
                        resource.destroy();
                    }
                    _ => {}
                });
            });
        },
    )
    .expect("layer shell global");
    ctx.globals.borrow_mut().push(global);
}

fn setup_xdg_wm_base(ctx: &Rc<Ctx>) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &XDG_WM_BASE_INTERFACE,
        6,
        move |client, version, id| {
            let base =
                Resource::create(client, &XDG_WM_BASE_INTERFACE, version, id).expect("wm base");
            let ctx = ctx2.clone();
            base.set_dispatcher(move |resource, opcode, mut args| match opcode {
                1 => {
                    let id = args.new_id();
                    let positioner = new_resource(resource, &XDG_POSITIONER_INTERFACE, id);
                    ctx.log("create_positioner");
                    let ctx = ctx.clone();
                    positioner.set_dispatcher(move |resource, opcode, mut args| {
                        let line = match opcode {
                            0 => {
                                resource.destroy();
                                "positioner destroy".to_owned()
                            }
                            1 => format!("set_size {} {}", args.int(), args.int()),
                            2 => format!(
                                "set_anchor_rect {} {} {} {}",
                                args.int(),
                                args.int(),
                                args.int(),
                                args.int()
                            ),
                            3 => format!("set_anchor {}", args.uint()),
                            4 => format!("set_gravity {}", args.uint()),
                            5 => format!("set_constraint_adjustment {}", args.uint()),
                            6 => format!("set_offset {} {}", args.int(), args.int()),
                            7 => "set_reactive".to_owned(),
                            other => format!("positioner request {other}"),
                        };
                        ctx.log(line);
                    });
                }
                2 => {
                    let id = args.new_id();
                    let surface = args.object().expect("surface");
                    let xdg_surface = new_resource(resource, &XDG_SURFACE_INTERFACE, id);
                    ctx.log("get_xdg_surface");
                    ctx.xdg_surfaces
                        .borrow_mut()
                        .insert(xdg_surface.id(), surface.id());
                    let ctx = ctx.clone();
                    xdg_surface.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => {
                            ctx.log("xdg_surface destroy");
                            resource.destroy();
                        }
                        1 => {
                            let id = args.new_id();
                            let toplevel = new_resource(resource, &XDG_TOPLEVEL_INTERFACE, id);
                            ctx.log("get_toplevel");
                            let surface = ctx.xdg_surfaces.borrow()[&resource.id()];
                            ctx.roles.borrow_mut().insert(
                                surface,
                                Role::Toplevel {
                                    xdg_surface: resource.clone(),
                                    toplevel: toplevel.clone(),
                                },
                            );
                            ctx.keep("toplevel", &toplevel);
                            let ctx = ctx.clone();
                            toplevel.set_dispatcher(move |resource, opcode, mut args| {
                                let line = match opcode {
                                    0 => {
                                        resource.destroy();
                                        "toplevel destroy".to_owned()
                                    }
                                    2 => format!("set_title {}", args.string().unwrap_or_default()),
                                    3 => {
                                        format!("set_app_id {}", args.string().unwrap_or_default())
                                    }
                                    7 => format!("set_max_size {} {}", args.int(), args.int()),
                                    8 => format!("set_min_size {} {}", args.int(), args.int()),
                                    9 => "set_maximized".to_owned(),
                                    10 => "unset_maximized".to_owned(),
                                    11 => format!("set_fullscreen {}", object_id(args.object())),
                                    12 => "unset_fullscreen".to_owned(),
                                    13 => "set_minimized".to_owned(),
                                    other => format!("toplevel request {other}"),
                                };
                                ctx.log(line);
                            });
                        }
                        2 => {
                            let id = args.new_id();
                            let parent = args.object();
                            let _positioner = args.object();
                            let popup = new_resource(resource, &XDG_POPUP_INTERFACE, id);
                            ctx.log(format!("get_popup parent {}", object_id(parent)));
                            let surface = ctx.xdg_surfaces.borrow()[&resource.id()];
                            ctx.roles.borrow_mut().insert(
                                surface,
                                Role::Popup {
                                    xdg_surface: resource.clone(),
                                    popup: popup.clone(),
                                },
                            );
                            ctx.keep("popup", &popup);
                            let ctx = ctx.clone();
                            popup.set_dispatcher(move |resource, opcode, mut args| {
                                let line = match opcode {
                                    0 => {
                                        resource.destroy();
                                        "popup destroy".to_owned()
                                    }
                                    1 => {
                                        let seat = args.object();
                                        format!(
                                            "grab seat {} serial {}",
                                            seat.is_some(),
                                            args.uint()
                                        )
                                    }
                                    2 => {
                                        let _positioner = args.object();
                                        let token = args.uint();
                                        resource.post_event(2, vec![RawArgument::Uint(token)]);
                                        format!("reposition {token}")
                                    }
                                    other => format!("popup request {other}"),
                                };
                                ctx.log(line);
                            });
                        }
                        4 => ctx.log(format!("xdg ack_configure {}", args.uint())),
                        _ => {}
                    });
                }
                3 => ctx.log(format!("pong {}", args.uint())),
                _ => {}
            });
        },
    )
    .expect("wm base global");
    ctx.globals.borrow_mut().push(global);
}

fn setup_seat(ctx: &Rc<Ctx>) {
    let global = Global::create(
        &ctx.display,
        &wayland::WL_SEAT_INTERFACE,
        9,
        |client, version, id| {
            let seat =
                Resource::create(client, &wayland::WL_SEAT_INTERFACE, version, id).expect("seat");
            // No capabilities: no devices.
            seat.post_event(0, vec![RawArgument::Uint(0)]);
            seat.set_dispatcher(|_, _, _| {});
        },
    )
    .expect("seat global");
    ctx.globals.borrow_mut().push(global);
}

fn setup_lock_manager(ctx: &Rc<Ctx>) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
        1,
        move |client, version, id| {
            let manager =
                Resource::create(client, &EXT_SESSION_LOCK_MANAGER_V1_INTERFACE, version, id)
                    .expect("lock manager");
            let ctx = ctx2.clone();
            manager.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 1 {
                    return;
                }
                let id = args.new_id();
                let lock = new_resource(resource, &EXT_SESSION_LOCK_V1_INTERFACE, id);
                ctx.log("lock");
                ctx.keep("lock", &lock);
                let ctx = ctx.clone();
                lock.set_dispatcher(move |resource, opcode, mut args| match opcode {
                    0 => {
                        ctx.log("lock destroy");
                        resource.destroy();
                    }
                    1 => {
                        let id = args.new_id();
                        let _surface = args.object();
                        let output = args.object();
                        let lock_surface =
                            new_resource(resource, &EXT_SESSION_LOCK_SURFACE_V1_INTERFACE, id);
                        ctx.log(format!("get_lock_surface output {}", object_id(output)));
                        let serial = ctx.next_serial();
                        let (w, h) = ctx.config.lock_surface_size;
                        lock_surface.post_event(
                            0,
                            vec![
                                RawArgument::Uint(serial),
                                RawArgument::Uint(w),
                                RawArgument::Uint(h),
                            ],
                        );
                        let ctx = ctx.clone();
                        lock_surface.set_dispatcher(
                            move |resource, opcode, mut args| match opcode {
                                0 => {
                                    ctx.log("lock surface destroy");
                                    resource.destroy();
                                }
                                1 => ctx.log(format!("lock ack_configure {}", args.uint())),
                                _ => {}
                            },
                        );
                    }
                    2 => {
                        ctx.log("unlock_and_destroy");
                        resource.destroy();
                    }
                    _ => {}
                });
            });
        },
    )
    .expect("lock manager global");
    ctx.globals.borrow_mut().push(global);
}

fn setup_activation(ctx: &Rc<Ctx>) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &XDG_ACTIVATION_V1_INTERFACE,
        1,
        move |client, version, id| {
            let activation = Resource::create(client, &XDG_ACTIVATION_V1_INTERFACE, version, id)
                .expect("activation");
            let ctx = ctx2.clone();
            activation.set_dispatcher(move |resource, opcode, mut args| match opcode {
                1 => {
                    let id = args.new_id();
                    let token = new_resource(resource, &XDG_ACTIVATION_TOKEN_V1_INTERFACE, id);
                    ctx.log("get_activation_token");
                    let ctx = ctx.clone();
                    token.set_dispatcher(move |resource, opcode, mut args| {
                        let line = match opcode {
                            0 => {
                                let serial = args.uint();
                                let seat = args.object();
                                format!("set_serial {serial} seat {}", seat.is_some())
                            }
                            1 => format!("set_app_id {}", args.string().unwrap_or_default()),
                            2 => format!("set_surface {}", object_id(args.object())),
                            3 => {
                                resource.post_event(
                                    0,
                                    vec![RawArgument::Str(Some("token-123".into()))],
                                );
                                "token commit".to_owned()
                            }
                            4 => {
                                resource.destroy();
                                "token destroy".to_owned()
                            }
                            other => format!("token request {other}"),
                        };
                        ctx.log(line);
                    });
                }
                2 => {
                    let token = args.string().unwrap_or_default();
                    let surface = args.object();
                    ctx.log(format!("activate {token} {}", object_id(surface)));
                }
                _ => {}
            });
        },
    )
    .expect("activation global");
    ctx.globals.borrow_mut().push(global);
}

fn setup_xdg_output(ctx: &Rc<Ctx>, version: u32) {
    let ctx2 = ctx.clone();
    let global = Global::create(
        &ctx.display,
        &ZXDG_OUTPUT_MANAGER_V1_INTERFACE,
        version,
        move |client, version, id| {
            let manager = Resource::create(client, &ZXDG_OUTPUT_MANAGER_V1_INTERFACE, version, id)
                .expect("xdg output manager");
            let ctx = ctx2.clone();
            manager.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 1 {
                    return;
                }
                let id = args.new_id();
                let output = args.object().expect("output");
                let xdg_output = new_resource(resource, &ZXDG_OUTPUT_V1_INTERFACE, id);
                let ctx3 = ctx.clone();
                xdg_output.set_dispatcher(move |resource, opcode, _| {
                    if opcode == 0 {
                        ctx3.log("xdg_output destroy");
                        resource.destroy();
                    }
                });
                // The spec of this output, by its resource.
                let name = output.user_data::<&'static str>().expect("an output");
                let spec = ctx
                    .specs
                    .borrow()
                    .iter()
                    .find(|s| s.name == name)
                    .cloned()
                    .expect("the output's spec");
                let (x, y) = spec.logical_position;
                let (w, h) = spec.logical_size;
                xdg_output.post_event(0, vec![RawArgument::Int(x), RawArgument::Int(y)]);
                xdg_output.post_event(1, vec![RawArgument::Int(w), RawArgument::Int(h)]);
                if xdg_output.version() >= 2 {
                    xdg_output.post_event(3, vec![RawArgument::Str(Some(spec.name.into()))]);
                    xdg_output.post_event(4, vec![RawArgument::Str(Some(spec.description.into()))]);
                }
                if xdg_output.version() >= 3 {
                    // v3: wl_output.done ends the xdg-output events.
                    output.post_event(2, vec![]);
                } else {
                    xdg_output.post_event(2, vec![]);
                }
            });
        },
    )
    .expect("xdg output global");
    ctx.globals.borrow_mut().push(global);
}

type Command = Box<dyn FnOnce(&Rc<Ctx>) + Send>;

/// A running test server.
pub(crate) struct TestServer {
    pub(crate) log: Log,
    commands: mpsc::Sender<Command>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    done: Arc<AtomicBool>,
}

impl TestServer {
    /// Starts the server and connects a client to it.
    pub(crate) fn start(config: ServerConfig) -> (TestServer, Connection) {
        let done = Arc::new(AtomicBool::new(false));
        watchdog(done.clone());
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let stop = Arc::new(AtomicBool::new(false));
        let log: Log = Arc::default();
        let (commands, receiver) = mpsc::channel::<Command>();
        let thread = {
            let stop = stop.clone();
            let log = log.clone();
            thread::spawn(move || serve(server_socket, config, stop, log, receiver))
        };
        let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
        (
            TestServer {
                log,
                commands,
                stop,
                thread: Some(thread),
                done,
            },
            conn,
        )
    }

    /// Runs `f` on the server thread (at its next dispatch).
    pub(crate) fn run(&self, f: impl FnOnce(&Rc<Ctx>) + Send + 'static) {
        self.commands.send(Box::new(f)).expect("server alive");
    }

    /// The log so far.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.log.lock().expect("log").clone()
    }

    /// Whether the log has `line`.
    pub(crate) fn has(&self, line: &str) -> bool {
        self.lines().iter().any(|l| l == line)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let result = thread.join();
            if result.is_err() && !thread::panicking() {
                panic!("the test server panicked");
            }
        }
        self.done.store(true, Ordering::SeqCst);
    }
}

fn watchdog(done: Arc<AtomicBool>) {
    thread::spawn(move || {
        for _ in 0..300 {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("a window protocol test hung for 30 s");
        std::process::abort();
    });
}

fn serve(
    socket: UnixStream,
    config: ServerConfig,
    stop: Arc<AtomicBool>,
    log: Log,
    commands: mpsc::Receiver<Command>,
) {
    let display = Display::create().expect("display");
    let ctx = Rc::new(Ctx {
        display,
        log,
        config: config.clone(),
        serial: Cell::new(100),
        roles: RefCell::new(HashMap::new()),
        configured: RefCell::new(Vec::new()),
        xdg_surfaces: RefCell::new(HashMap::new()),
        objects: RefCell::new(HashMap::new()),
        outputs: RefCell::new(Vec::new()),
        specs: RefCell::new(Vec::new()),
        globals: RefCell::new(Vec::new()),
    });
    setup_compositor(&ctx);
    if config.seat {
        setup_seat(&ctx);
    }
    if config.layer_shell {
        setup_layer_shell(&ctx);
    }
    if config.xdg_wm_base {
        setup_xdg_wm_base(&ctx);
    }
    if config.lock_manager {
        setup_lock_manager(&ctx);
    }
    if config.activation {
        setup_activation(&ctx);
    }
    if config.xdg_output_version > 0 {
        setup_xdg_output(&ctx, config.xdg_output_version);
    }
    for spec in config.outputs.clone() {
        Ctx::add_output(&ctx, spec);
    }
    let _client = ctx.display.create_client(socket.into()).expect("client");
    let event_loop = ctx.display.get_event_loop();
    while !stop.load(Ordering::SeqCst) {
        while let Ok(command) = commands.try_recv() {
            command(&ctx);
        }
        event_loop.dispatch(5).expect("server dispatch");
        ctx.display.flush_clients();
    }
}

/// Dispatches the client until `done` holds (10 s at most).
pub(crate) fn wait_for(conn: &Connection, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        conn.flush().ok();
        conn.dispatch_timeout(Some(Duration::from_millis(20)))
            .expect("dispatch");
    }
}

/// Dispatches until the server logged `line`.
pub(crate) fn wait_for_line(conn: &Connection, server: &TestServer, line: &str) {
    wait_for(conn, line, || server.has(line));
}
