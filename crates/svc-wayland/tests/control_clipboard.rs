// HyperTK integration test, no upstream counterpart.
//
// Clipboard management against a fake compositor (HyperWM's server core on
// a thread), over ext-data-control-v1 and wlr-data-control-unstable-v1
// (version 2, and version 1 without the primary selection). Expected values
// come from the protocol XMLs: the event order (`data_offer`, `offer`,
// `selection`), the request opcodes, and the pipes of `receive` and `send`
// (the fake writes and closes, or reads until end of file).

mod control_support;

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use control_support::{Fake, Log, run_until};
use hypertk_core::EventLoop;
use hypertk_protocols::BindError;
use hypertk_protocols::ext_data_control_v1::{
    EXT_DATA_CONTROL_DEVICE_V1_INTERFACE, EXT_DATA_CONTROL_MANAGER_V1_INTERFACE,
    EXT_DATA_CONTROL_OFFER_V1_INTERFACE, EXT_DATA_CONTROL_SOURCE_V1_INTERFACE,
};
use hypertk_protocols::wayland::{CcWlSeat, WL_SEAT_INTERFACE};
use hypertk_protocols::wlr_data_control_unstable_v1::{
    ZWLR_DATA_CONTROL_DEVICE_V1_INTERFACE, ZWLR_DATA_CONTROL_MANAGER_V1_INTERFACE,
    ZWLR_DATA_CONTROL_OFFER_V1_INTERFACE, ZWLR_DATA_CONTROL_SOURCE_V1_INTERFACE,
};
use hypertk_svc_wayland::{
    DataControl, DataControlProtocol, Error, SelectionChange, SelectionData, SelectionKind,
};
use hypertk_wayland_client::{Interface, RawArgument};
use hyperwm_wayland_server::{Display, Global, Resource};

const WAIT: Duration = Duration::from_secs(10);

/// The interface tables of one protocol; the requests and events of the two
/// have the same opcodes.
#[derive(Clone, Copy)]
struct Ifaces {
    name: &'static str,
    manager: &'static Interface,
    device: &'static Interface,
    source: &'static Interface,
    offer: &'static Interface,
    manager_version: u32,
}

const EXT: Ifaces = Ifaces {
    name: "ext",
    manager: &EXT_DATA_CONTROL_MANAGER_V1_INTERFACE,
    device: &EXT_DATA_CONTROL_DEVICE_V1_INTERFACE,
    source: &EXT_DATA_CONTROL_SOURCE_V1_INTERFACE,
    offer: &EXT_DATA_CONTROL_OFFER_V1_INTERFACE,
    manager_version: 1,
};

const WLR: Ifaces = Ifaces {
    name: "wlr",
    manager: &ZWLR_DATA_CONTROL_MANAGER_V1_INTERFACE,
    device: &ZWLR_DATA_CONTROL_DEVICE_V1_INTERFACE,
    source: &ZWLR_DATA_CONTROL_SOURCE_V1_INTERFACE,
    offer: &ZWLR_DATA_CONTROL_OFFER_V1_INTERFACE,
    manager_version: 2,
};

const WLR_V1: Ifaces = Ifaces {
    manager_version: 1,
    ..WLR
};

/// Device events.
const DATA_OFFER: u16 = 0;
const SELECTION: u16 = 1;
const FINISHED: u16 = 2;
const PRIMARY_SELECTION: u16 = 3;
/// Source events.
const SEND: u16 = 0;
const CANCELLED: u16 = 1;
/// Offer events.
const OFFER: u16 = 0;

/// How the fake answers `receive`.
#[derive(Clone)]
enum Reply {
    /// Writes the bytes and closes the pipe.
    Data(Vec<u8>),
    /// Keeps the pipe open and silent.
    Hang,
}

/// What `send` produced: the type and the bytes the client wrote.
type Received = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// What the fake keeps for the commands.
#[derive(Default)]
struct State {
    protocol: Cell<Option<&'static str>>,
    device: RefCell<Option<Resource>>,
    sources: RefCell<Vec<Resource>>,
    offers: RefCell<Vec<Resource>>,
    held: Rc<RefCell<Vec<OwnedFd>>>,
    log: Log,
}

impl State {
    /// A new offer with `mimes`, made the current one of `kind`; returns
    /// the offer's object id.
    fn introduce(&self, kind: SelectionKind, mimes: &[&str], reply: Reply) -> u32 {
        let device = self.device.borrow().clone().expect("the device exists");
        let client = device.client().expect("client");
        let ifaces = if self.protocol.get() == Some("ext") {
            EXT
        } else {
            WLR
        };
        let offer = Resource::create(
            &client,
            ifaces.offer,
            ifaces.offer.version.min(device.version()),
            0,
        )
        .expect("offer");
        let log = self.log.clone();
        let held = self.held.clone();
        offer.set_dispatcher(move |resource, opcode, mut args| match opcode {
            // receive(mime, fd)
            0 => {
                let mime = args.string().expect("mime");
                let fd = args.fd();
                log.push(format!("receive mime={mime}"));
                match reply.clone() {
                    Reply::Data(bytes) => {
                        thread::spawn(move || {
                            let _ = File::from(fd).write_all(&bytes);
                        });
                    }
                    Reply::Hang => held.borrow_mut().push(fd),
                }
            }
            // destroy
            1 => {
                log.push(format!("offer.destroy id={}", resource.id()));
                resource.destroy();
            }
            _ => {}
        });
        device.post_event(DATA_OFFER, vec![RawArgument::NewId(offer.id())]);
        for mime in mimes {
            offer.post_event(OFFER, vec![RawArgument::Str(Some((*mime).to_owned()))]);
        }
        let opcode = match kind {
            SelectionKind::Clipboard => SELECTION,
            SelectionKind::Primary => PRIMARY_SELECTION,
        };
        device.post_event(opcode, vec![RawArgument::Object(offer.id())]);
        let id = offer.id();
        self.offers.borrow_mut().push(offer);
        id
    }

    /// `selection(null)` or `primary_selection(null)`.
    fn empty(&self, kind: SelectionKind) {
        let opcode = match kind {
            SelectionKind::Clipboard => SELECTION,
            SelectionKind::Primary => PRIMARY_SELECTION,
        };
        let device = self.device.borrow().clone().expect("the device exists");
        device.post_event(opcode, vec![RawArgument::Object(0)]);
    }

    /// Asks the `index`th source for `mime`: sends `send` with a pipe and
    /// collects what is written to it in `received`.
    fn request(&self, index: usize, mime: &str, received: Received) {
        let source = self.sources.borrow()[index].clone();
        let (read, write) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).expect("pipe");
        source.post_event(
            SEND,
            vec![
                RawArgument::Str(Some(mime.to_owned())),
                RawArgument::Fd(write.as_raw_fd()),
            ],
        );
        // The event carries its own duplicate of the write end.
        drop(write);
        let mime = mime.to_owned();
        let log = self.log.clone();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            File::from(read)
                .read_to_end(&mut bytes)
                .expect("read the pipe");
            log.push(format!("sent mime={mime} len={}", bytes.len()));
            received.lock().expect("received").push((mime, bytes));
        });
    }
}

fn setup(display: &Display, log: &Log, offered: Vec<Ifaces>) -> (Vec<Global>, Rc<State>) {
    let state = Rc::new(State {
        log: log.clone(),
        ..State::default()
    });
    let mut globals = Vec::new();
    globals.push(
        Global::create(display, &WL_SEAT_INTERFACE, 5, |client, version, id| {
            Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
        })
        .expect("seat global"),
    );
    for ifaces in offered {
        let manager_log = log.clone();
        let manager_state = state.clone();
        globals.push(
            Global::create(
                display,
                ifaces.manager,
                ifaces.manager_version,
                move |client, version, id| {
                    let manager =
                        Resource::create(client, ifaces.manager, version, id).expect("manager");
                    let log = manager_log.clone();
                    let state = manager_state.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        // create_data_source(new_id)
                        0 => {
                            let id = args.new_id();
                            let client = resource.client().expect("client");
                            let source = Resource::create(
                                &client,
                                ifaces.source,
                                ifaces.source.version.min(resource.version()),
                                id,
                            )
                            .expect("source");
                            let log = log.clone();
                            source.set_dispatcher(move |resource, opcode, mut args| match opcode {
                                // offer(mime)
                                0 => log.push(format!(
                                    "source.offer id={} mime={}",
                                    resource.id(),
                                    args.string().expect("mime")
                                )),
                                // destroy
                                1 => {
                                    log.push(format!("source.destroy id={}", resource.id()));
                                    resource.destroy();
                                }
                                _ => {}
                            });
                            state.sources.borrow_mut().push(source);
                        }
                        // get_data_device(new_id, seat)
                        1 => {
                            let id = args.new_id();
                            let _seat = args.object().expect("seat");
                            let client = resource.client().expect("client");
                            let device =
                                Resource::create(&client, ifaces.device, resource.version(), id)
                                    .expect("device");
                            let device_log = log.clone();
                            device.set_dispatcher(move |resource, opcode, mut args| {
                                let log = &device_log;
                                match opcode {
                                    // set_selection(source) and set_primary_selection(source)
                                    0 | 2 => {
                                        let name = if opcode == 0 {
                                            "set_selection"
                                        } else {
                                            "set_primary_selection"
                                        };
                                        let source = args.object().map_or(0, |source| source.id());
                                        log.push(format!("{name} source={source}"));
                                    }
                                    // destroy
                                    1 => {
                                        log.push("device.destroy");
                                        resource.destroy();
                                    }
                                    _ => {}
                                }
                            });
                            log.push(format!("get_data_device protocol={}", ifaces.name));
                            state.protocol.set(Some(ifaces.name));
                            *state.device.borrow_mut() = Some(device);
                        }
                        // destroy
                        2 => {
                            log.push("manager.destroy");
                            resource.destroy();
                        }
                        _ => {}
                    });
                },
            )
            .expect("data control global"),
        );
    }
    (globals, state)
}

fn start(offered: &[Ifaces]) -> Fake<Rc<State>> {
    let offered = offered.to_vec();
    Fake::start("control_clipboard", move |display, log| {
        setup(display, log, offered)
    })
}

/// A started fake, the client's event loop and the service.
struct Rig {
    fake: Fake<Rc<State>>,
    _seat: hypertk_wayland_client::Sp<CcWlSeat>,
    event_loop: EventLoop,
    control: DataControl,
    changes: Rc<RefCell<Vec<SelectionChange>>>,
    _subscription: hypertk_svc_wayland::Subscription,
}

fn rig(ifaces: Ifaces) -> Rig {
    let fake = start(&[ifaces]);
    let event_loop = fake.event_loop();
    let seat = CcWlSeat::new(fake.globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    let control = DataControl::new(&fake.conn, &fake.globals, &seat).expect("data control");
    fake.roundtrip();
    let changes = Rc::new(RefCell::new(Vec::new()));
    let subscription = {
        let changes = changes.clone();
        control.subscribe(move |change| changes.borrow_mut().push(change.clone()))
    };
    Rig {
        fake,
        _seat: seat,
        event_loop,
        control,
        changes,
        _subscription: subscription,
    }
}

impl Rig {
    /// Dispatches the loop until `condition`; panics after the timeout.
    fn wait(&self, what: &str, condition: impl FnMut() -> bool) {
        assert!(
            run_until(&self.event_loop, WAIT, condition),
            "timed out waiting for {what}; the fake saw {:?}",
            self.fake.log.lines()
        );
    }

    fn introduce(&self, kind: SelectionKind, mimes: &'static [&'static str], reply: Reply) {
        let before = self.changes.borrow().len();
        self.fake.run(move |state| {
            state.introduce(kind, mimes, reply);
        });
        self.wait("the selection event", || {
            self.changes.borrow().len() > before
        });
    }
}

/// Instantiates every test body for ext-data-control and wlr-data-control
/// (version 2), the two protocols that offer the primary selection.
macro_rules! both_protocols {
    ($($(#[$meta:meta])* fn $name:ident($proto:ident) $body:block)*) => {
        mod ext {
            use super::*;
            $( $(#[$meta])* #[test] fn $name() { let $proto = EXT; $body } )*
        }
        mod wlr {
            use super::*;
            $( $(#[$meta])* #[test] fn $name() { let $proto = WLR; $body } )*
        }
    };
}

both_protocols! {
    fn offers_become_the_current_selection(proto) {
        let rig = rig(proto);
        assert_eq!(rig.control.protocol(), if proto.name == "ext" {
            DataControlProtocol::Ext
        } else {
            DataControlProtocol::Wlr
        });
        assert!(rig.control.supports_primary());
        assert!(rig.control.selection(SelectionKind::Clipboard).is_none());
        assert!(!rig.control.is_finished());

        rig.introduce(
            SelectionKind::Clipboard,
            &["text/plain;charset=utf-8", "text/html"],
            Reply::Data(Vec::new()),
        );
        let first = rig.control.selection(SelectionKind::Clipboard).expect("clipboard offer");
        assert_eq!(first.mime_types(), ["text/plain;charset=utf-8", "text/html"]);
        assert!(first.is_valid());
        assert!(rig.control.selection(SelectionKind::Primary).is_none());
        assert_eq!(
            *rig.changes.borrow(),
            [SelectionChange { kind: SelectionKind::Clipboard, offer: Some(first.clone()) }]
        );

        // The primary selection is separate.
        rig.introduce(SelectionKind::Primary, &["text/plain"], Reply::Data(Vec::new()));
        let primary = rig.control.selection(SelectionKind::Primary).expect("primary offer");
        assert_eq!(primary.mime_types(), ["text/plain"]);
        assert!(first.is_valid(), "another kind leaves the clipboard offer alone");

        // A new clipboard offer replaces and destroys the old one.
        rig.introduce(SelectionKind::Clipboard, &["image/png"], Reply::Data(Vec::new()));
        let second = rig.control.selection(SelectionKind::Clipboard).expect("second offer");
        assert_ne!(first, second);
        assert_eq!(second.mime_types(), ["image/png"]);
        assert!(!first.is_valid(), "the replaced offer is invalid");
        assert!(second.is_valid());
        assert!(rig.fake.log.wait_for_prefix(WAIT, "offer.destroy"));
        assert_eq!(rig.fake.log.count("offer.destroy"), 1);

        // An empty selection invalidates the current offer.
        let before = rig.changes.borrow().len();
        rig.fake.run(|state| state.empty(SelectionKind::Clipboard));
        rig.wait("the empty selection", || rig.changes.borrow().len() > before);
        assert!(rig.control.selection(SelectionKind::Clipboard).is_none());
        assert!(!second.is_valid());
        let last = rig.changes.borrow().last().cloned().expect("change");
        assert_eq!(last, SelectionChange { kind: SelectionKind::Clipboard, offer: None });
        assert!(primary.is_valid());
        assert_eq!(rig.changes.borrow().len(), 4);
    }

    fn receiving_reads_what_the_offering_client_writes(proto) {
        let rig = rig(proto);
        rig.introduce(
            SelectionKind::Clipboard,
            &["text/plain"],
            Reply::Data("héllo wörld".as_bytes().to_vec()),
        );
        let offer = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        let bytes = rig
            .event_loop
            .block_on(offer.receive("text/plain", 1024))
            .expect("loop")
            .expect("receive");
        assert_eq!(bytes, "héllo wörld".as_bytes());
        assert_eq!(rig.fake.log.with_prefix("receive"), ["receive mime=text/plain"]);
    }

    fn receiving_handles_empty_and_large_data(proto) {
        let rig = rig(proto);
        rig.introduce(SelectionKind::Clipboard, &["application/x-empty"], Reply::Data(Vec::new()));
        let offer = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        let bytes = rig
            .event_loop
            .block_on(offer.receive("application/x-empty", 16))
            .expect("loop")
            .expect("receive");
        assert!(bytes.is_empty());

        let large: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
        let expected = large.clone();
        rig.introduce(SelectionKind::Primary, &["application/octet-stream"], Reply::Data(large));
        let offer = rig.control.selection(SelectionKind::Primary).expect("offer");
        let bytes = rig
            .event_loop
            .block_on(offer.receive("application/octet-stream", 1 << 20))
            .expect("loop")
            .expect("receive");
        assert_eq!(bytes.len(), expected.len());
        assert!(bytes == expected, "the bytes differ");
    }

    fn receiving_is_bounded_by_max_bytes(proto) {
        let rig = rig(proto);
        rig.introduce(
            SelectionKind::Clipboard,
            &["text/plain"],
            Reply::Data(b"0123456789".to_vec()),
        );
        let offer = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        let result = rig
            .event_loop
            .block_on(offer.receive("text/plain", 9))
            .expect("loop");
        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
        // Exactly the limit is fine.
        let bytes = rig
            .event_loop
            .block_on(offer.receive("text/plain", 10))
            .expect("loop")
            .expect("receive");
        assert_eq!(bytes, b"0123456789");
    }

    fn receiving_gives_up_after_five_seconds(proto) {
        let rig = rig(proto);
        rig.introduce(SelectionKind::Clipboard, &["text/plain"], Reply::Hang);
        let offer = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        let started = Instant::now();
        let result = rig
            .event_loop
            .block_on(offer.receive("text/plain", 1024))
            .expect("loop");
        let elapsed = started.elapsed();
        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
        assert!(
            elapsed >= Duration::from_millis(4900) && elapsed < Duration::from_secs(9),
            "{elapsed:?}"
        );
    }

    fn receive_fd_gives_the_read_end_of_a_pipe(proto) {
        let rig = rig(proto);
        rig.introduce(
            SelectionKind::Clipboard,
            &["text/plain"],
            Reply::Data(b"through the pipe".to_vec()),
        );
        let offer = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        let fd = offer.receive_fd("text/plain").expect("receive_fd");
        // The request was flushed before the call returned.
        let mut bytes = Vec::new();
        File::from(fd).read_to_end(&mut bytes).expect("read");
        assert_eq!(bytes, b"through the pipe");
    }

    fn an_invalid_offer_cannot_be_received(proto) {
        let rig = rig(proto);
        rig.introduce(SelectionKind::Clipboard, &["text/plain"], Reply::Data(b"x".to_vec()));
        let old = rig.control.selection(SelectionKind::Clipboard).expect("offer");
        rig.introduce(SelectionKind::Clipboard, &["text/plain"], Reply::Data(b"y".to_vec()));
        assert!(!old.is_valid());
        assert!(matches!(old.receive_fd("text/plain"), Err(Error::Gone)));
        let result = rig
            .event_loop
            .block_on(old.receive("text/plain", 16))
            .expect("loop");
        assert!(matches!(result, Err(Error::Gone)), "{result:?}");
    }

    fn setting_a_selection_offers_the_types_and_serves_the_bytes(proto) {
        let rig = rig(proto);
        let data = SelectionData::text("héllo");
        rig.control
            .set_selection(SelectionKind::Clipboard, data)
            .expect("set_selection");
        assert!(rig.control.owns_selection(SelectionKind::Clipboard));
        assert!(!rig.control.owns_selection(SelectionKind::Primary));
        assert!(rig.fake.log.wait_for_prefix(WAIT, "set_selection"));
        let lines = rig.fake.log.lines();
        let offered: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.split_once(" mime=").map(|(_, mime)| mime))
            .collect();
        assert_eq!(
            offered,
            ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"]
        );
        let source_id = lines
            .iter()
            .find_map(|line| line.strip_prefix("source.offer id=")?.split(' ').next())
            .expect("source id")
            .to_owned();
        assert!(lines.iter().any(|line| *line == format!("set_selection source={source_id}")));

        let received: Received = Received::default();
        for mime in ["text/plain;charset=utf-8", "STRING", "image/png"] {
            let received = received.clone();
            let mime = mime.to_owned();
            rig.fake.run(move |state| state.request(0, &mime, received));
        }
        rig.wait("the three transfers", || received.lock().expect("received").len() == 3);
        let mut received = received.lock().expect("received").clone();
        received.sort();
        assert_eq!(
            received,
            [
                ("STRING".to_owned(), "héllo".as_bytes().to_vec()),
                ("image/png".to_owned(), Vec::new()),
                ("text/plain;charset=utf-8".to_owned(), "héllo".as_bytes().to_vec()),
            ]
        );
    }

    fn a_large_selection_is_written_on_the_loop(proto) {
        let rig = rig(proto);
        let large: Vec<u8> = (0..1_500_000u32).map(|n| (n % 253) as u8).collect();
        rig.control
            .set_selection(
                SelectionKind::Clipboard,
                SelectionData::new().with("application/octet-stream", large.clone()),
            )
            .expect("set_selection");
        assert!(rig.fake.log.wait_for_prefix(WAIT, "set_selection"));
        let received: Received = Received::default();
        {
            let received = received.clone();
            rig.fake.run(move |state| state.request(0, "application/octet-stream", received));
        }
        rig.wait("the transfer", || !received.lock().expect("received").is_empty());
        let received = received.lock().expect("received");
        assert_eq!(received[0].1.len(), large.len());
        assert!(received[0].1 == large, "the bytes differ");
    }

    fn setting_without_types_is_invalid(proto) {
        let rig = rig(proto);
        assert!(matches!(
            rig.control.set_selection(SelectionKind::Clipboard, SelectionData::new()),
            Err(Error::Invalid(_))
        ));
        rig.fake.roundtrip();
        assert_eq!(rig.fake.log.count("set_selection"), 0);
        assert!(!rig.control.owns_selection(SelectionKind::Clipboard));
    }

    fn duplicate_types_are_offered_once(proto) {
        let rig = rig(proto);
        let data = SelectionData {
            entries: vec![
                ("text/plain".to_owned(), Rc::from(&b"one"[..])),
                ("text/plain".to_owned(), Rc::from(&b"two"[..])),
            ],
        };
        rig.control.set_selection(SelectionKind::Clipboard, data).expect("set");
        assert!(rig.fake.log.wait_for_prefix(WAIT, "set_selection"));
        assert_eq!(rig.fake.log.count("source.offer"), 1);
    }

    fn the_primary_selection_is_set_separately(proto) {
        let rig = rig(proto);
        rig.control
            .set_selection(SelectionKind::Primary, SelectionData::text("primary"))
            .expect("set primary");
        assert!(rig.fake.log.wait_for_prefix(WAIT, "set_primary_selection"));
        assert_eq!(rig.fake.log.count("set_selection"), 0);
        assert!(rig.control.owns_selection(SelectionKind::Primary));
        assert!(!rig.control.owns_selection(SelectionKind::Clipboard));
        rig.control.clear_selection(SelectionKind::Primary).expect("clear primary");
        assert!(rig.fake.log.wait_for(WAIT, |lines| {
            lines.iter().any(|line| line == "set_primary_selection source=0")
        }));
        assert!(!rig.control.owns_selection(SelectionKind::Primary));
    }

    fn replacing_a_selection_destroys_the_old_source_after_setting_the_new(proto) {
        let rig = rig(proto);
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("one"))
            .expect("first");
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("two"))
            .expect("second");
        assert!(rig.fake.log.wait_for_prefix(WAIT, "source.destroy"));
        let lines = rig.fake.log.lines();
        let sets: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with("set_selection"))
            .map(|(index, _)| index)
            .collect();
        let destroy = lines
            .iter()
            .position(|line| line.starts_with("source.destroy"))
            .expect("destroy");
        assert_eq!(sets.len(), 2);
        assert!(destroy > sets[1], "{lines:?}");
        assert_eq!(rig.fake.log.count("source.destroy"), 1);
        assert!(rig.control.owns_selection(SelectionKind::Clipboard));
        // The new source serves "two".
        let received: Received = Received::default();
        {
            let received = received.clone();
            rig.fake.run(move |state| state.request(1, "TEXT", received));
        }
        rig.wait("the transfer", || !received.lock().expect("received").is_empty());
        assert_eq!(received.lock().expect("received")[0].1, b"two");
    }

    fn cancelled_ends_the_ownership(proto) {
        let rig = rig(proto);
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("mine"))
            .expect("set");
        assert!(rig.control.owns_selection(SelectionKind::Clipboard));
        rig.fake.roundtrip();
        rig.fake.run(|state| state.sources.borrow()[0].post_event(CANCELLED, vec![]));
        rig.wait("the cancellation", || !rig.control.owns_selection(SelectionKind::Clipboard));
        // The loop flushes the destroy request the handler queued.
        rig.wait("the source's destruction", || rig.fake.log.count("source.destroy") == 1);
        // Owning again works.
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("again"))
            .expect("set again");
        assert!(rig.control.owns_selection(SelectionKind::Clipboard));
    }

    fn clearing_removes_the_selection_and_the_source(proto) {
        let rig = rig(proto);
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("mine"))
            .expect("set");
        rig.control.clear_selection(SelectionKind::Clipboard).expect("clear");
        assert!(!rig.control.owns_selection(SelectionKind::Clipboard));
        assert!(rig.fake.log.wait_for(WAIT, |lines| {
            lines.iter().any(|line| line == "set_selection source=0")
                && lines.iter().any(|line| line.starts_with("source.destroy"))
        }));
    }

    fn finished_makes_every_call_fail_with_gone(proto) {
        let rig = rig(proto);
        rig.introduce(SelectionKind::Clipboard, &["text/plain"], Reply::Data(b"x".to_vec()));
        rig.introduce(SelectionKind::Primary, &["text/plain"], Reply::Data(b"y".to_vec()));
        let clipboard = rig.control.selection(SelectionKind::Clipboard).expect("clipboard");
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("mine"))
            .expect("set");
        let before = rig.changes.borrow().len();
        rig.fake.run(|state| {
            state.device.borrow().as_ref().expect("device").post_event(FINISHED, vec![]);
        });
        rig.wait("finished", || rig.control.is_finished());
        assert!(!clipboard.is_valid());
        assert!(rig.control.selection(SelectionKind::Clipboard).is_none());
        assert!(rig.control.selection(SelectionKind::Primary).is_none());
        assert!(!rig.control.owns_selection(SelectionKind::Clipboard));
        // Both selections that had an offer are reported empty.
        assert_eq!(rig.changes.borrow().len(), before + 2);
        assert!(rig.changes.borrow()[before..].iter().all(|change| change.offer.is_none()));
        assert!(matches!(
            rig.control.set_selection(SelectionKind::Clipboard, SelectionData::text("x")),
            Err(Error::Gone)
        ));
        assert!(matches!(rig.control.clear_selection(SelectionKind::Clipboard), Err(Error::Gone)));
        assert!(matches!(clipboard.receive_fd("text/plain"), Err(Error::Gone)));
        // The protocol wants the finished device destroyed (the loop flushes
        // the request the handler queued).
        rig.wait("the device's destruction", || rig.fake.log.count("device.destroy") == 1);
    }

    fn dropping_every_handle_destroys_the_objects(proto) {
        let rig = rig(proto);
        rig.control
            .set_selection(SelectionKind::Clipboard, SelectionData::text("mine"))
            .expect("set");
        rig.introduce(SelectionKind::Primary, &["text/plain"], Reply::Data(Vec::new()));
        let Rig { fake, _seat, control, changes, _subscription, event_loop } = rig;
        drop((changes, _subscription));
        let clone = control.clone();
        drop(control);
        fake.roundtrip();
        assert_eq!(fake.log.count("device.destroy"), 0, "a clone is alive");
        drop(clone);
        assert!(fake.log.wait_for(WAIT, |lines| {
            ["source.destroy", "offer.destroy", "device.destroy", "manager.destroy"]
                .iter()
                .all(|prefix| lines.iter().any(|line| line.starts_with(prefix)))
        }), "{:?}", fake.log.lines());
        drop(event_loop);
    }
}

#[test]
fn wlr_version_one_has_no_primary_selection() {
    let rig = rig(WLR_V1);
    assert_eq!(rig.control.protocol(), DataControlProtocol::Wlr);
    assert!(!rig.control.supports_primary());
    assert!(matches!(
        rig.control
            .set_selection(SelectionKind::Primary, SelectionData::text("x")),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        rig.control.clear_selection(SelectionKind::Primary),
        Err(Error::Unsupported(_))
    ));
    rig.fake.roundtrip();
    assert_eq!(rig.fake.log.count("set_primary_selection"), 0);
    // The clipboard works.
    rig.control
        .set_selection(SelectionKind::Clipboard, SelectionData::text("x"))
        .expect("clipboard");
    assert!(rig.fake.log.wait_for_prefix(WAIT, "set_selection"));
}

fn bind(fake: &Fake<Rc<State>>) -> Result<DataControl, Error> {
    let seat = CcWlSeat::new(fake.globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    let control = DataControl::new(&fake.conn, &fake.globals, &seat);
    // The seat stays bound for as long as the process runs the test.
    std::mem::forget(seat);
    control
}

#[test]
fn ext_is_preferred_and_wlr_is_the_fallback() {
    let fake = start(&[WLR, EXT]);
    let control = bind(&fake).expect("both offered");
    assert_eq!(control.protocol(), DataControlProtocol::Ext);
    fake.roundtrip();
    assert_eq!(
        fake.log.with_prefix("get_data_device"),
        ["get_data_device protocol=ext"]
    );
    drop(control);

    let fake = start(&[WLR]);
    let control = bind(&fake).expect("only wlr");
    assert_eq!(control.protocol(), DataControlProtocol::Wlr);
    assert!(control.supports_primary());
    fake.roundtrip();
    assert_eq!(
        fake.log.with_prefix("get_data_device"),
        ["get_data_device protocol=wlr"]
    );

    let fake = start(&[EXT]);
    let control = bind(&fake).expect("only ext");
    assert_eq!(control.protocol(), DataControlProtocol::Ext);
    assert!(control.supports_primary());
}

#[test]
fn without_either_protocol_binding_fails() {
    let fake = start(&[]);
    let error = bind(&fake).expect_err("nothing offered");
    assert!(
        matches!(error, Error::Bind(BindError::Missing(_))),
        "{error}"
    );
}

#[test]
fn receiving_without_an_event_loop_fails_instead_of_panicking() {
    let fake = start(&[EXT]);
    let seat = CcWlSeat::new(fake.globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    let control = DataControl::new(&fake.conn, &fake.globals, &seat).expect("control");
    fake.roundtrip();
    fake.run(|state| {
        state.introduce(
            SelectionKind::Clipboard,
            &["text/plain"],
            Reply::Data(b"x".to_vec()),
        );
    });
    assert!(fake.dispatch_until(WAIT, || {
        control.selection(SelectionKind::Clipboard).is_some()
    }));
    let offer = control.selection(SelectionKind::Clipboard).expect("offer");
    // This thread has no hypertk event loop.
    let result = futures_lite::future::block_on(offer.receive("text/plain", 16));
    assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
    // Nothing was requested from the offering client.
    fake.roundtrip();
    assert_eq!(fake.log.count("receive"), 0);
    // The blocking pipe of `receive_fd` works without a loop.
    let mut bytes = Vec::new();
    File::from(offer.receive_fd("text/plain").expect("receive_fd"))
        .read_to_end(&mut bytes)
        .expect("read");
    assert_eq!(bytes, b"x");
}
