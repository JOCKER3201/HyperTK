// HyperTK, no upstream counterpart: whether the compositor accepts an image
// description, learnt from a description of the player's own with the same
// parameters. The behaviour follows mpvbackground (MIT; DESIGN.md, "Colour
// management": wait for the description's `ready` before using it; "on
// `failed`, log and fall back to the SDR path (no tagging)"; screen.rs,
// `color_resolved`). Owner: video-player.
//! Image description checks of a [`crate::player::WaylandOutputs`].
//!
//! `hypertk-present` sets a surface's description and only logs when the
//! compositor fails it, so a surface output would keep presenting PQ
//! pixels that the compositor shows untagged (as SDR, with wrong colours).
//! Before a surface output presents on the passthrough path it asks
//! [`DescriptionChecks::verdict`] for the passthrough description: the
//! first call creates the same parametric description (the transfer
//! function, the primaries and, with the `set_luminances` feature, the
//! luminances, in the units hypertk-present sends) on the outputs' own
//! `wp_color_manager_v1` and answers [`Verdict::Pending`] until the
//! compositor's `ready` (or `ready2`) or `failed` arrives; the answer is
//! kept for the connection. Every resolution runs the subscribers (on the
//! next loop iteration, outside the event's dispatch): the surface outputs
//! present again, a failed description sends them down the tone-mapped
//! SDR path.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use hypertk_core::EventLoop;
use hypertk_present::{ImageDescription, TransferFunction};
use hypertk_protocols::color_management_v1::{
    CcWpColorManagerV1, CcWpImageDescriptionCreatorParamsV1, CcWpImageDescriptionV1,
    WpColorManagerV1Primaries as Primaries, WpColorManagerV1TransferFunction as Tf,
};
use hypertk_wayland_client::Sp;

/// What the compositor made of a description.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Verdict {
    /// Asked, no answer yet.
    Pending,
    /// `ready`: the description can be used.
    Ready,
    /// `failed`: the compositor cannot use it.
    Failed,
}

struct Entry {
    description: ImageDescription,
    verdict: Verdict,
    /// The description object while it is pending.
    object: Option<Sp<CcWpImageDescriptionV1>>,
}

type Subscriber = Rc<dyn Fn()>;

/// The checks of one connection (module docs). `!Send`.
pub(crate) struct DescriptionChecks {
    manager: Option<Sp<CcWpColorManagerV1>>,
    set_luminances: bool,
    event_loop: EventLoop,
    entries: RefCell<Vec<Entry>>,
    subscribers: RefCell<Vec<(u64, Subscriber)>>,
    next_id: Cell<u64>,
}

impl DescriptionChecks {
    /// Checks on `manager` (none: every description counts as ready, as
    /// nothing is tagged then); `set_luminances` whether the compositor
    /// supports that feature (hypertk-present sends the luminances only
    /// then).
    pub(crate) fn new(
        manager: Option<Sp<CcWpColorManagerV1>>,
        set_luminances: bool,
        event_loop: &EventLoop,
    ) -> Rc<DescriptionChecks> {
        Rc::new(DescriptionChecks {
            manager,
            set_luminances,
            event_loop: event_loop.clone(),
            entries: RefCell::new(Vec::new()),
            subscribers: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
        })
    }

    /// Calls `callback` after each resolution; returns the id for
    /// [`DescriptionChecks::unsubscribe`].
    pub(crate) fn subscribe(&self, callback: impl Fn() + 'static) -> u64 {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        self.subscribers.borrow_mut().push((id, Rc::new(callback)));
        id
    }

    /// Removes a subscriber.
    pub(crate) fn unsubscribe(&self, id: u64) {
        self.subscribers.borrow_mut().retain(|(i, _)| *i != id);
    }

    /// The compositor's answer for `description`, asking it on the first
    /// call (module docs).
    pub(crate) fn verdict(self: &Rc<Self>, description: &ImageDescription) -> Verdict {
        if let Some(entry) = self
            .entries
            .borrow()
            .iter()
            .find(|e| e.description == *description)
        {
            return entry.verdict;
        }
        let Some(manager) = self.manager.as_ref() else {
            return Verdict::Ready;
        };
        let tf = match description.transfer {
            TransferFunction::Pq => Tf::ST2084_PQ,
            TransferFunction::Hlg => Tf::HLG,
            TransferFunction::Linear => Tf::EXT_LINEAR,
            // The SDR description is never checked: when the compositor
            // fails it the surface stays untagged, which is SDR anyway.
            TransferFunction::Srgb => return Verdict::Ready,
        };
        let primaries = if description.bt2020 {
            Primaries::BT2020
        } else {
            Primaries::SRGB
        };
        let Some(creator) = manager
            .send_create_parametric_creator()
            .map(CcWpImageDescriptionCreatorParamsV1::new)
        else {
            return Verdict::Ready;
        };
        creator.send_set_tf_named(tf);
        creator.send_set_primaries_named(primaries);
        if self.set_luminances {
            // The units of hypertk-present: the minimum in 0.0001 cd/m², the
            // maximum and the reference in cd/m².
            creator.send_set_luminances(
                (description.min_luminance.max(0.0) * 10_000.0) as u32,
                description.max_luminance.max(0.0) as u32,
                description.reference_luminance.max(0.0) as u32,
            );
        }
        let Some(object) = creator.send_create().map(CcWpImageDescriptionV1::new) else {
            return Verdict::Ready;
        };
        let w = Rc::downgrade(self);
        let key = *description;
        object.set_ready(move |_, _| {
            if let Some(checks) = w.upgrade() {
                checks.resolve(&key, Verdict::Ready, "");
            }
        });
        let w = Rc::downgrade(self);
        object.set_ready2(move |_, _, _| {
            if let Some(checks) = w.upgrade() {
                checks.resolve(&key, Verdict::Ready, "");
            }
        });
        let w = Rc::downgrade(self);
        object.set_failed(move |_, cause, message| {
            if let Some(checks) = w.upgrade() {
                checks.resolve(&key, Verdict::Failed, &format!("{}: {message}", cause.0));
            }
        });
        self.entries.borrow_mut().push(Entry {
            description: *description,
            verdict: Verdict::Pending,
            object: Some(object),
        });
        Verdict::Pending
    }

    /// The compositor answered for `description`.
    fn resolve(self: &Rc<Self>, description: &ImageDescription, verdict: Verdict, why: &str) {
        let object = {
            let mut entries = self.entries.borrow_mut();
            let Some(entry) = entries
                .iter_mut()
                .find(|e| e.description == *description && e.verdict == Verdict::Pending)
            else {
                return;
            };
            entry.verdict = verdict;
            entry.object.take()
        };
        if verdict == Verdict::Failed {
            log::warn!(
                "the compositor refused the image description {description:?} ({why}); \
                 video surfaces use the SDR path"
            );
        } else {
            log::debug!("the compositor accepts the image description {description:?}");
        }
        // Outside the event's dispatch: the description object goes, the
        // subscribers present again.
        let w: Weak<DescriptionChecks> = Rc::downgrade(self);
        self.event_loop
            .add_idle(move || {
                if let Some(object) = object {
                    object.send_destroy();
                }
                let Some(checks) = w.upgrade() else { return };
                let subscribers: Vec<(u64, Subscriber)> = checks.subscribers.borrow().clone();
                for (id, callback) in subscribers {
                    // A callback may unsubscribe another one.
                    if checks.subscribers.borrow().iter().any(|(i, _)| *i == id) {
                        callback();
                    }
                }
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    //! Against a fake `wp_color_manager_v1` (version 1) on HyperWM's server
    //! core: request and event numbers and units from
    //! color-management-v1.xml (wayland-protocols); the luminances of the
    //! passthrough description from mpvbackground's DESIGN.md (min 50 =
    //! 0.005 cd/m² in 0.0001 units, max the peak, reference 203).

    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use hypertk_protocols::GlobalList;
    use hypertk_protocols::color_management_v1 as cm;
    use hypertk_wayland_client::{Connection, RawArgument};
    use hyperwm_wayland_server::{Display, Global, Resource};

    use crate::player::hdr::{HdrSettings, passthrough_description};

    /// What the fake compositor saw: per created description its
    /// `(tf_named, primaries_named, luminances)`.
    type Seen = Arc<Mutex<Vec<(u32, u32, Option<(u32, u32, u32)>)>>>;

    /// Serves one client: descriptions whose maximum luminance is above
    /// `refuse_above` fail (cause 3, `unsupported`), the others are ready.
    fn run_server(socket: UnixStream, stop: Arc<AtomicBool>, seen: Seen, refuse_above: u32) {
        let display = Display::create().expect("display");
        let _global = Global::create(
            &display,
            &cm::WP_COLOR_MANAGER_V1_INTERFACE,
            1,
            move |client, version, id| {
                let manager =
                    Resource::create(client, &cm::WP_COLOR_MANAGER_V1_INTERFACE, version, id)
                        .expect("manager");
                let seen = seen.clone();
                manager.set_dispatcher(move |resource, opcode, mut args| {
                    // create_parametric_creator(new_id)
                    if opcode != 5 {
                        return;
                    }
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let creator = Resource::create(
                        &client,
                        &cm::WP_IMAGE_DESCRIPTION_CREATOR_PARAMS_V1_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("creator");
                    let params = Arc::new(Mutex::new((0u32, 0u32, None)));
                    let seen = seen.clone();
                    creator.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        // create(new_id): destroys the creator.
                        0 => {
                            let id = args.new_id();
                            let client = resource.client().expect("client");
                            let description = Resource::create(
                                &client,
                                &cm::WP_IMAGE_DESCRIPTION_V1_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("description");
                            description.set_dispatcher(|resource, opcode, _| {
                                if opcode == 0 {
                                    resource.destroy();
                                }
                            });
                            let p = *params.lock().unwrap();
                            seen.lock().unwrap().push(p);
                            let max = p.2.map_or(0, |l| l.1);
                            if max > refuse_above {
                                description.post_event(
                                    0,
                                    vec![
                                        RawArgument::Uint(3),
                                        RawArgument::Str(Some("too bright".into())),
                                    ],
                                );
                            } else {
                                description.post_event(1, vec![RawArgument::Uint(7)]);
                            }
                            resource.destroy();
                        }
                        1 => params.lock().unwrap().0 = args.uint(),
                        3 => params.lock().unwrap().1 = args.uint(),
                        5 => {
                            let min = args.uint();
                            let max = args.uint();
                            let reference = args.uint();
                            params.lock().unwrap().2 = Some((min, max, reference));
                        }
                        _ => {}
                    });
                });
            },
        )
        .expect("global");
        let _client = display.create_client(socket.into()).expect("client");
        let event_loop = display.get_event_loop();
        while !stop.load(Ordering::SeqCst) {
            event_loop.dispatch(10).expect("server dispatch");
            display.flush_clients();
        }
    }

    struct Fixture {
        conn: Connection,
        checks: Rc<DescriptionChecks>,
        event_loop: EventLoop,
        seen: Seen,
        stop: Arc<AtomicBool>,
        server: Option<thread::JoinHandle<()>>,
    }

    impl Fixture {
        fn new(refuse_above: u32, set_luminances: bool) -> Fixture {
            let (client, server) = UnixStream::pair().expect("socketpair");
            let stop = Arc::new(AtomicBool::new(false));
            let seen: Seen = Arc::default();
            let thread = {
                let (stop, seen) = (stop.clone(), seen.clone());
                thread::spawn(move || run_server(server, stop, seen, refuse_above))
            };
            let conn = Connection::connect_to_fd(client.into()).expect("connect");
            let globals = GlobalList::new(&conn).expect("registry");
            let manager = cm::CcWpColorManagerV1::new(
                globals
                    .bind(&cm::WP_COLOR_MANAGER_V1_INTERFACE, 1..=2)
                    .expect("bind"),
            );
            let event_loop = EventLoop::new().expect("event loop");
            let checks = DescriptionChecks::new(Some(manager), set_luminances, &event_loop);
            Fixture {
                conn,
                checks,
                event_loop,
                seen,
                stop,
                server: Some(thread),
            }
        }

        /// One round trip, then the loop's idle callbacks.
        fn settle(&self) {
            self.conn.roundtrip().expect("roundtrip");
            self.event_loop
                .dispatch(Some(Duration::ZERO))
                .expect("dispatch");
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(server) = self.server.take() {
                let _ = server.join();
            }
        }
    }

    #[test]
    fn an_accepted_passthrough_description_is_ready() {
        let f = Fixture::new(u32::MAX, true);
        let resolutions = Rc::new(Cell::new(0));
        let r = resolutions.clone();
        f.checks.subscribe(move || r.set(r.get() + 1));
        let description = passthrough_description(&HdrSettings::default());
        assert_eq!(f.checks.verdict(&description), Verdict::Pending);
        assert_eq!(f.checks.verdict(&description), Verdict::Pending);
        f.settle();
        assert_eq!(f.checks.verdict(&description), Verdict::Ready);
        assert_eq!(resolutions.get(), 1);
        // st2084_pq is 11 and bt2020 is 6 in color-management-v1; the
        // luminances of a 1000 cd/m² peak as mpvbackground sends them; one
        // description for both calls.
        assert_eq!(
            *f.seen.lock().unwrap(),
            vec![(11, 6, Some((50, 1000, 203)))]
        );
        // The answer is kept: no second description.
        f.settle();
        assert_eq!(f.checks.verdict(&description), Verdict::Ready);
        assert_eq!(f.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_description_sends_the_surfaces_to_the_sdr_path() {
        let f = Fixture::new(1000, true);
        let resolutions = Rc::new(Cell::new(0));
        let r = resolutions.clone();
        let id = f.checks.subscribe(move || r.set(r.get() + 1));
        let accepted = passthrough_description(&HdrSettings::default());
        let refused = passthrough_description(&HdrSettings {
            peak_nits: 4000,
            ..HdrSettings::default()
        });
        assert_eq!(f.checks.verdict(&refused), Verdict::Pending);
        assert_eq!(f.checks.verdict(&accepted), Verdict::Pending);
        f.settle();
        assert_eq!(f.checks.verdict(&refused), Verdict::Failed);
        assert_eq!(f.checks.verdict(&accepted), Verdict::Ready);
        assert_eq!(resolutions.get(), 2);
        // The path a surface output then takes: the compositor counts as
        // unable to show PQ, so HDR content is tone mapped.
        let color = crate::types::ColorInfo {
            primaries: crate::types::ColorPrimaries::Bt2020,
            transfer: crate::types::TransferCharacteristics::Pq,
            matrix: crate::types::MatrixCoefficients::Bt2020Ncl,
            ..crate::types::ColorInfo::UNSPECIFIED
        };
        let support = crate::player::hdr::ColorSupport {
            available: true,
            parametric: true,
            set_luminances: true,
            pq: true,
            bt2020: true,
        };
        let display = crate::player::hdr::DisplayColor { hdr: true };
        let settings = HdrSettings {
            peak_nits: 4000,
            ..HdrSettings::default()
        };
        let choose = |verdict| {
            crate::player::surface::path_with_verdict(
                &color, &settings, &display, &support, true, verdict,
            )
        };
        use crate::player::hdr::OutputPath;
        assert_eq!(
            choose(f.checks.verdict(&refused)),
            Some(OutputPath::ToneMapped)
        );
        assert_eq!(choose(Verdict::Ready), Some(OutputPath::Passthrough));
        assert_eq!(choose(Verdict::Pending), None);
        // Unsubscribed callbacks do not run.
        f.checks.unsubscribe(id);
        let third = passthrough_description(&HdrSettings {
            peak_nits: 600,
            ..HdrSettings::default()
        });
        f.checks.verdict(&third);
        f.settle();
        assert_eq!(f.checks.verdict(&third), Verdict::Ready);
        assert_eq!(resolutions.get(), 2);
    }

    #[test]
    fn without_set_luminances_no_luminances_are_sent() {
        let f = Fixture::new(u32::MAX, false);
        let description = passthrough_description(&HdrSettings::default());
        f.checks.verdict(&description);
        f.settle();
        assert_eq!(f.checks.verdict(&description), Verdict::Ready);
        assert_eq!(*f.seen.lock().unwrap(), vec![(11, 6, None)]);
    }

    #[test]
    fn without_a_manager_or_for_sdr_nothing_is_asked() {
        let f = Fixture::new(0, true);
        // One loop per thread: the fixture's.
        let checks = DescriptionChecks::new(None, true, &f.event_loop);
        let description = passthrough_description(&HdrSettings::default());
        assert_eq!(checks.verdict(&description), Verdict::Ready);
        assert_eq!(
            f.checks.verdict(&crate::player::hdr::sdr_description()),
            Verdict::Ready
        );
        f.settle();
        assert!(f.seen.lock().unwrap().is_empty());
    }
}
