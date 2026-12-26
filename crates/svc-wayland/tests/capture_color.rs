// HyperTK integration test, no upstream counterpart.
//
// `OutputColors` against a fake color manager (version 2) on HyperWM's
// server core: an output's description becomes `ready2` and streams its
// information (primaries_named 9, tf_named 11, luminances(2, 1000, 203),
// target_primaries, target_luminance(50, 1000), an ICC file, done);
// `image_description_changed` brings a new one that replaces it; `failed`
// clears it. Expected values: color-management-v1.xml (enum values and the
// units of each event: chromaticities × 1 000 000, min_lum × 10 000).

mod capture_support;

use std::cell::RefCell;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::rc::Rc;

use capture_support::{Fake, World, global, watchdog};
use hypertk_protocols::{color_management_v1 as cm, wayland};
use hypertk_svc_wayland::{
    Chromaticities, ImageDescription, Luminances, NamedPrimaries, NamedTransfer, OutputColors,
    TransferFunction,
};
use hypertk_wayland_client::RawArgument;
use hyperwm_wayland_server::{Display, Global, Resource};

/// The ICC "profile" the second description carries (any bytes).
const ICC: &[u8] = b"not really an ICC profile, but bytes";

fn send_description(world: &Rc<World>, info: &Resource) {
    let generation = world.config("generation", 1);
    if generation == 1 {
        info.post_event(3, vec![RawArgument::Uint(9)]);
        info.post_event(5, vec![RawArgument::Uint(11)]);
        info.post_event(
            6,
            vec![
                RawArgument::Uint(2),
                RawArgument::Uint(1000),
                RawArgument::Uint(203),
            ],
        );
        // BT.2020 primaries and D65 (the mastering display's).
        info.post_event(
            7,
            [
                708_000, 292_000, 170_000, 797_000, 131_000, 46_000, 312_700, 329_000,
            ]
            .into_iter()
            .map(RawArgument::Int)
            .collect(),
        );
        info.post_event(8, vec![RawArgument::Uint(50), RawArgument::Uint(1000)]);
        info.post_event(9, vec![RawArgument::Uint(1000)]);
        info.post_event(10, vec![RawArgument::Uint(400)]);
    } else {
        let memfd =
            rustix::fs::memfd_create("icc", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
        let mut file = std::fs::File::from(memfd);
        file.write_all(ICC).expect("write");
        info.post_event(
            1,
            vec![
                RawArgument::Fd(file.as_raw_fd()),
                RawArgument::Uint(ICC.len() as u32),
            ],
        );
        info.post_event(
            2,
            [
                640_000, 330_000, 300_000, 600_000, 150_000, 60_000, 312_700, 329_000,
            ]
            .into_iter()
            .map(RawArgument::Int)
            .collect(),
        );
        info.post_event(4, vec![RawArgument::Uint(22_000)]);
        drop(file);
    }
    info.post_event(0, vec![]);
    info.destroy();
}

fn setup(display: &Display, world: &Rc<World>) -> Vec<Global> {
    vec![global(
        display,
        world,
        &cm::WP_COLOR_MANAGER_V1_INTERFACE,
        2,
        "manager",
        |world, r, opcode, mut args| {
            if opcode != 1 {
                return;
            }
            // get_output(id, output)
            let id = args.new_id();
            let client = r.client().expect("client");
            let output =
                Resource::create(&client, &cm::WP_COLOR_MANAGEMENT_OUTPUT_V1_INTERFACE, 2, id)
                    .expect("cm output");
            world.set("cm_output", &output);
            let world = world.clone();
            output.set_dispatcher(move |output, opcode, mut args| match opcode {
                0 => {
                    world.log("cm_output.destroy");
                    output.destroy();
                }
                1 => {
                    let id = args.new_id();
                    let description = Resource::create(
                        &output.client().expect("client"),
                        &cm::WP_IMAGE_DESCRIPTION_V1_INTERFACE,
                        2,
                        id,
                    )
                    .expect("description");
                    world.log("get_image_description");
                    let w = world.clone();
                    description.set_dispatcher(move |description, opcode, mut args| match opcode {
                        0 => {
                            w.log("description.destroy");
                            description.destroy();
                        }
                        1 => {
                            let id = args.new_id();
                            let info = Resource::create(
                                &description.client().expect("client"),
                                &cm::WP_IMAGE_DESCRIPTION_INFO_V1_INTERFACE,
                                2,
                                id,
                            )
                            .expect("info");
                            send_description(&w, &info);
                        }
                        _ => {}
                    });
                    if world.config("fail", 0) == 1 {
                        description.post_event(
                            0,
                            vec![
                                RawArgument::Uint(3),
                                RawArgument::Str(Some("no output".into())),
                            ],
                        );
                    } else {
                        let identity = world.config("generation", 1) as u32;
                        description
                            .post_event(2, vec![RawArgument::Uint(0), RawArgument::Uint(identity)]);
                    }
                }
                _ => {}
            });
        },
    )]
}

#[test]
fn output_descriptions_follow_the_compositor() {
    let done_flag = watchdog("output_descriptions_follow_the_compositor", 60);
    let fake = Fake::start(setup);
    let output = wayland::CcWlOutput::new(
        fake.globals
            .bind(&wayland::WL_OUTPUT_INTERFACE, 1..=4)
            .expect("wl_output"),
    );
    let colors = OutputColors::new(&fake.conn, &fake.globals).expect("color manager");
    assert_eq!(colors.version(), 2);
    let watch = colors
        .watch(&output.proxy().expect("output"))
        .expect("watch");
    assert_eq!(watch.output(), output.proxy().expect("output"));
    let seen: Rc<RefCell<Vec<ImageDescription>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let _subscription = watch.subscribe(move |d| sink.borrow_mut().push(d.clone()));
    assert!(fake.pump_until(std::time::Duration::from_secs(10), || {
        watch.description().is_some()
    }));
    let first = watch.description().expect("first description");
    assert_eq!(first.identity, 1);
    assert_eq!(first.named_primaries, Some(NamedPrimaries::DisplayP3));
    assert_eq!(
        first.transfer_function,
        Some(TransferFunction::Named(NamedTransfer::St2084Pq))
    );
    assert_eq!(
        first.luminances,
        Some(Luminances {
            min: 0.0002,
            max: 1000.0,
            reference: 203.0,
        })
    );
    assert_eq!(
        first.target_primaries,
        Some(Chromaticities {
            red: (0.708, 0.292),
            green: (0.170, 0.797),
            blue: (0.131, 0.046),
            white: (0.3127, 0.329),
        })
    );
    assert_eq!(first.target_luminance, Some((0.005, 1000.0)));
    assert_eq!(first.target_max_cll, Some(1000));
    assert_eq!(first.target_max_fall, Some(400));
    assert_eq!(first.primaries, None);
    assert_eq!(first.icc_profile, None);
    assert!(first.is_hdr());
    fake.wait_log("description.destroy");

    // The output's description changes: the new one replaces it at done.
    fake.config("generation", 2);
    fake.run(|world| world.object("cm_output").post_event(0, vec![]));
    assert!(fake.pump_until(std::time::Duration::from_secs(10), || {
        watch.description().is_some_and(|d| d.identity == 2)
    }));
    let second = watch.description().expect("second description");
    assert_eq!(second.icc_profile.as_deref(), Some(ICC));
    assert_eq!(
        second.primaries,
        Some(Chromaticities {
            red: (0.64, 0.33),
            green: (0.3, 0.6),
            blue: (0.15, 0.06),
            white: (0.3127, 0.329),
        })
    );
    assert_eq!(second.transfer_function, Some(TransferFunction::Power(2.2)));
    assert_eq!(second.named_primaries, None);
    assert_eq!(second.luminances, None);
    assert!(!second.is_hdr());
    assert_eq!(*seen.borrow(), vec![first.clone(), second.clone()]);

    // A failed description clears it.
    fake.config("fail", 1);
    fake.run(|world| world.object("cm_output").post_event(0, vec![]));
    assert!(fake.pump_until(std::time::Duration::from_secs(10), || {
        watch.description().is_none()
    }));
    assert_eq!(seen.borrow().len(), 2);

    drop(watch);
    fake.wait_log("cm_output.destroy");
    done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
}
