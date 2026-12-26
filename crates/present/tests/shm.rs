// HyperTK, no upstream counterpart: an integration test.
//
// hypertk-present against the in-process test compositor (tests/common) on
// Mesa's lavapipe, without a real compositor: the globals and the default
// dmabuf feedback (format table, main device, tranches), the fallback to
// wl_shm when the device cannot export dmabufs, the shm pools and buffers,
// the committed pixels read back by the compositor, damage, the viewport
// destination for a fractional scale, frame callbacks with presentation
// feedback timing, buffer ages, the release handler, reallocation, and
// frames that are dropped unpresented or outlive their ring.
// `harness = false`: Vulkan is pointed at lavapipe before any thread starts.

mod common;

use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use common::{BufferInfo, Config, DmabufConfig, Event, REFRESH_NS, TestServer};
use hypertk_core::EventLoop;
use hypertk_core::geom::IRect;
use hypertk_present::{
    DmabufFormat, FrameTiming, PresentContext, PresentSurface, Scale, SurfaceOptions, SyncMode,
};
use hypertk_protocols::GlobalList;
use hypertk_vk::format::{DRM_FORMAT_MOD_LINEAR, fourcc};
use hypertk_vk::{Context, ContextOptions, DrmNode, testing, vk};
use hypertk_wayland_client::Connection;

const NV_MOD: u64 = 0x0300_0000_0060_6014;

fn fake_main_device() -> DrmNode {
    DrmNode {
        major: 226,
        minor: 129,
    }
}

fn dmabuf_config() -> DmabufConfig {
    DmabufConfig {
        table: vec![
            (fourcc::ARGB8888, NV_MOD),
            (fourcc::ARGB8888, DRM_FORMAT_MOD_LINEAR),
            (fourcc::XRGB8888, DRM_FORMAT_MOD_LINEAR),
        ],
        main_device: fake_main_device().dev_t(),
        tranches: vec![(1, vec![0]), (0, vec![1, 2])],
    }
}

fn connect(socket: UnixStream) -> (Connection, GlobalList, EventLoop, PresentContext) {
    let conn = Connection::connect_to_fd(socket.into()).expect("connect");
    let globals = GlobalList::new(&conn).expect("registry");
    let event_loop = EventLoop::new().expect("event loop");
    let ctx = PresentContext::new(&conn, &globals, &event_loop).expect("present context");
    (conn, globals, event_loop, ctx)
}

fn shm_flow(vulkan: &Context) {
    let (server, socket) = TestServer::start(Config {
        dmabuf: Some(dmabuf_config()),
        presentation: true,
        viewporter: true,
        fractional_scale: Some(180),
        release_at_commit: true,
        ..Default::default()
    });
    let (conn, _globals, _event_loop, ctx) = connect(socket);

    // Globals and the default feedback.
    let caps = ctx.capabilities();
    assert!(caps.dmabuf && caps.shm && caps.presentation_time && caps.viewporter);
    assert!(caps.fractional_scale);
    assert!(!caps.explicit_sync && !caps.fifo && !caps.commit_timing && !caps.color_management);
    assert_eq!(ctx.main_device(), Some(fake_main_device()));
    assert_eq!(ctx.vulkan_options().drm_node, Some(fake_main_device()));
    assert_eq!(
        ctx.dmabuf_formats(),
        vec![
            DmabufFormat {
                fourcc: fourcc::ARGB8888,
                modifier: NV_MOD,
                scanout: true
            },
            DmabufFormat {
                fourcc: fourcc::ARGB8888,
                modifier: DRM_FORMAT_MOD_LINEAR,
                scanout: false
            },
            DmabufFormat {
                fourcc: fourcc::XRGB8888,
                modifier: DRM_FORMAT_MOD_LINEAR,
                scanout: false
            },
        ]
    );

    let surface = ctx.create_surface();
    let mut ps = PresentSurface::new(&ctx, vulkan, surface, SurfaceOptions::default())
        .expect("present surface");
    let scales = Rc::new(RefCell::new(Vec::new()));
    let s = scales.clone();
    ps.set_scale_handler(move |scale| s.borrow_mut().push(scale));
    let timings: Rc<RefCell<Vec<FrameTiming>>> = Rc::new(RefCell::new(Vec::new()));
    let t = timings.clone();
    ps.set_frame_handler(move |timing| t.borrow_mut().push(timing));
    let releases = Rc::new(Cell::new(0));
    let r = releases.clone();
    ps.set_release_handler(move || r.set(r.get() + 1));
    conn.roundtrip().expect("roundtrip");
    assert_eq!(ps.scale(), Scale(180));
    assert_eq!(*scales.borrow(), vec![Scale(180)]);

    // Not before a size is known.
    assert!(ps.acquire().is_err());
    ps.set_logical_size(64, 40);
    assert_eq!(ps.logical_size(), (64, 40));
    assert_eq!(
        ps.buffer_size(),
        (96, 60),
        "round(64 x 1.5), round(40 x 1.5)"
    );

    // First frame: lavapipe cannot export dmabufs here, so wl_shm.
    let frame = ps.acquire().expect("acquire").expect("a free buffer");
    let can_export = vulkan.supports_dmabuf_image(
        vk::Format::B8G8R8A8_UNORM,
        DRM_FORMAT_MOD_LINEAR,
        vk::ImageUsageFlags::COLOR_ATTACHMENT,
        vk::Extent2D {
            width: 96,
            height: 60,
        },
    );
    if can_export {
        println!("shm: note: lavapipe exports dmabufs here; the shm flow is forced below");
    }
    assert_eq!(frame.age, 0);
    assert_eq!(frame.size, (96, 60));
    assert_eq!(frame.scale, 1.5);
    assert_eq!(frame.old_layout, vk::ImageLayout::UNDEFINED);
    assert_eq!(frame.final_layout, vk::ImageLayout::GENERAL);
    if !can_export {
        assert_eq!(ps.sync_mode(), SyncMode::Shm);
        assert!(!frame.foreign);
        assert_eq!(frame.acquire_wait, None);
    }
    if ps.sync_mode() != SyncMode::Shm {
        // Covered by the forced-shm surface below.
        return;
    }
    common::render(vulkan, &frame, [1.0, 0.0, 0.0, 1.0]);
    ps.request_frame();
    ps.present(frame, &[]).expect("present");

    let (commit, others) = server.wait_commit();
    let pools = others
        .iter()
        .filter(|e| matches!(e, Event::ShmPool { size: 23040 }))
        .count();
    assert_eq!(pools, 3, "three pools of 96 x 4 x 60 bytes: {others:?}");
    assert!(others.contains(&Event::ShmBuffer {
        width: 96,
        height: 60,
        stride: 384,
        format: 0
    }));
    assert!(others.contains(&Event::SurfaceFeedback));
    assert!(others.contains(&Event::Viewport));
    assert!(others.contains(&Event::FractionalScale));
    let Event::Commit {
        buffer,
        damage,
        buffer_scale,
        destination,
        acquire,
        frame_callbacks,
        presentation_feedbacks,
        ..
    } = commit
    else {
        unreachable!()
    };
    // Red in ARGB8888 is stored B, G, R, A.
    assert_eq!(
        buffer,
        Some(BufferInfo::Shm {
            width: 96,
            height: 60,
            stride: 384,
            format: 0,
            first: [0, 0, 255, 255],
            last: [0, 0, 255, 255],
        })
    );
    assert_eq!(damage, vec![[0, 0, 96, 60]]);
    assert_eq!(
        buffer_scale, 1,
        "the viewport maps the buffer, not the buffer scale"
    );
    assert_eq!(destination, Some((64, 40)));
    assert_eq!(acquire, None);
    assert_eq!(frame_callbacks, 1);
    assert_eq!(presentation_feedbacks, 1);

    // The frame callback after the presentation feedback.
    conn.roundtrip().expect("roundtrip");
    {
        let timings = timings.borrow();
        assert_eq!(timings.len(), 1);
        let timing = timings[0];
        let presented = timing.last_presented.expect("presentation feedback");
        assert_eq!(
            presented.time,
            Duration::from_nanos(1_000_000_000 + u64::from(REFRESH_NS))
        );
        assert_eq!(
            presented.refresh,
            Some(Duration::from_nanos(u64::from(REFRESH_NS)))
        );
        assert_eq!(presented.sequence, 1);
        assert_eq!(presented.flags, 1);
        assert_eq!(timing.callback_time, Duration::from_millis(1016));
        assert_eq!(
            timing.target_time,
            presented.time + Duration::from_nanos(u64::from(REFRESH_NS))
        );
    }

    // Two more frames with damage rectangles; no frame callback requested.
    for (i, color) in [[0.0, 1.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]]
        .iter()
        .enumerate()
    {
        let frame = ps.acquire().unwrap().expect("free buffer");
        assert_eq!(frame.age, 0, "buffer {} was never presented", i + 1);
        common::render(vulkan, &frame, *color);
        ps.present(frame, &[IRect::new(1, 2, 3, 4), IRect::new(10, 10, 5, 5)])
            .unwrap();
        let (commit, _) = server.wait_commit();
        let Event::Commit {
            damage,
            frame_callbacks,
            buffer,
            ..
        } = commit
        else {
            unreachable!()
        };
        assert_eq!(damage, vec![[1, 2, 3, 4], [10, 10, 5, 5]]);
        assert_eq!(frame_callbacks, 0);
        let Some(BufferInfo::Shm { first, .. }) = buffer else {
            panic!("shm buffer")
        };
        let expected = if i == 0 {
            [0, 255, 0, 255]
        } else {
            [255, 0, 0, 255]
        };
        assert_eq!(first, expected);
    }
    conn.roundtrip().unwrap();

    // The first buffer again: its content is three frames old.
    let frame = ps.acquire().unwrap().expect("free buffer");
    assert_eq!(frame.age, 3);
    assert_eq!(frame.old_layout, vk::ImageLayout::GENERAL);
    // Hold all three: the next acquire has nothing.
    let second = ps.acquire().unwrap().expect("free buffer");
    let third = ps.acquire().unwrap().expect("free buffer");
    assert!(ps.acquire().unwrap().is_none());
    assert_eq!(releases.get(), 0);
    common::render(vulkan, &frame, [1.0, 1.0, 1.0, 1.0]);
    ps.present(frame, &[]).unwrap();
    server.wait_commit();
    // The compositor releases it: the release handler fires once.
    conn.roundtrip().unwrap();
    assert_eq!(releases.get(), 1);
    drop((second, third));

    // A hidden surface drops its buffers; the next acquire reallocates.
    ps.release_buffers();
    ps.set_logical_size(32, 32);
    let frame = ps.acquire().unwrap().expect("reallocated buffer");
    assert_eq!(frame.size, (48, 48));
    assert_eq!(frame.age, 0);
    common::render(vulkan, &frame, [0.0, 0.0, 0.0, 1.0]);
    ps.present(frame, &[]).unwrap();
    let (commit, others) = server.wait_commit();
    assert_eq!(
        others
            .iter()
            .filter(|e| matches!(e, Event::ShmPool { .. }))
            .count(),
        3
    );
    let Event::Commit {
        destination,
        buffer: Some(BufferInfo::Shm { width, height, .. }),
        ..
    } = commit
    else {
        panic!("shm commit")
    };
    assert_eq!((width, height), (48, 48));
    assert_eq!(destination, Some((32, 32)));
    // Colour management is ignored without the protocol.
    ps.set_image_description(Some(Default::default())).unwrap();
}

fn integer_scale_without_viewporter(vulkan: &Context) {
    let (server, socket) = TestServer::start(Config {
        preferred_buffer_scale: Some(2),
        release_at_commit: true,
        ..Default::default()
    });
    let (conn, _globals, _event_loop, ctx) = connect(socket);
    let caps = ctx.capabilities();
    assert!(!caps.dmabuf && caps.shm && !caps.viewporter);
    assert_eq!(ctx.main_device(), None);
    let mut ps = PresentSurface::new(
        &ctx,
        vulkan,
        ctx.create_surface(),
        SurfaceOptions {
            formats: vec![fourcc::XRGB8888],
            buffer_count: 2,
            force_shm: true,
            image_description: None,
        },
    )
    .expect("present surface");
    assert_eq!(ps.sync_mode(), SyncMode::Shm);
    conn.roundtrip().unwrap();
    assert_eq!(ps.scale(), Scale(240));
    ps.set_logical_size(10, 5);
    assert_eq!(ps.buffer_size(), (20, 10));
    let frame = ps.acquire().unwrap().expect("buffer");
    common::render(vulkan, &frame, [0.5, 0.5, 0.5, 1.0]);
    ps.present(frame, &[]).unwrap();
    let (commit, others) = server.wait_commit();
    assert!(others.contains(&Event::ShmBuffer {
        width: 20,
        height: 10,
        stride: 80,
        format: 1
    }));
    let Event::Commit {
        buffer_scale,
        destination,
        buffer: Some(BufferInfo::Shm { first, last, .. }),
        ..
    } = commit
    else {
        panic!("shm commit")
    };
    assert_eq!(buffer_scale, 2);
    assert_eq!(destination, None);
    for px in [first, last] {
        for c in &px[..3] {
            assert!((127..=128).contains(c), "grey {px:?}");
        }
    }
}

/// Regression: a frame dropped without being presented (a failed render)
/// gives its buffer back, and a frame of a reallocated ring is not
/// presented in place of the new ring's buffer.
fn dropped_and_stale_frames(vulkan: &Context) {
    let (server, socket) = TestServer::start(Config {
        release_at_commit: true,
        ..Default::default()
    });
    let (_conn, _globals, _event_loop, ctx) = connect(socket);
    let mut ps = PresentSurface::new(
        &ctx,
        vulkan,
        ctx.create_surface(),
        SurfaceOptions {
            formats: vec![fourcc::ARGB8888],
            buffer_count: 2,
            force_shm: true,
            image_description: None,
        },
    )
    .expect("present surface");
    ps.set_logical_size(8, 8);
    // More failed renders than buffers: each dropped frame frees its buffer.
    for _ in 0..5 {
        let frame = ps.acquire().unwrap().expect("a free buffer after a drop");
        drop(frame);
    }
    let a = ps.acquire().unwrap().expect("first buffer");
    let b = ps.acquire().unwrap().expect("second buffer");
    assert!(ps.acquire().unwrap().is_none(), "both buffers are out");
    drop(b);
    let b = ps.acquire().unwrap().expect("the dropped frame's buffer");
    drop((a, b));

    // A frame acquired before a resize is stale after the reallocation.
    let stale = ps.acquire().unwrap().expect("buffer");
    ps.set_logical_size(4, 4);
    let fresh = ps.acquire().unwrap().expect("buffer of the new ring");
    assert_eq!(fresh.size, (4, 4));
    ps.present(stale, &[]).unwrap();
    assert!(
        !server
            .drain()
            .iter()
            .any(|e| matches!(e, Event::Commit { .. })),
        "a stale frame is not committed"
    );
    common::render(vulkan, &fresh, [1.0, 0.0, 0.0, 1.0]);
    ps.present(fresh, &[]).unwrap();
    let (commit, _) = server.wait_commit();
    let Event::Commit {
        buffer: Some(BufferInfo::Shm { width, first, .. }),
        ..
    } = commit
    else {
        panic!("shm commit")
    };
    assert_eq!(width, 4);
    assert_eq!(first[2], 255, "the fresh frame's pixels: {first:?}");
}

fn main() {
    // SAFETY: no other thread exists yet.
    if !unsafe { testing::use_lavapipe() } {
        println!("shm: skipped (Mesa's lavapipe is not installed)");
        return;
    }
    hypertk_core::log::init_for_tests();
    let done = common::watchdog("shm", 60);
    let vulkan = Context::new(&ContextOptions {
        application_name: "hypertk-present test".into(),
        allow_software: true,
        ..Default::default()
    })
    .expect("lavapipe context");
    let cases: &[(&str, &dyn Fn())] = &[
        ("shm_flow", &|| shm_flow(&vulkan)),
        ("integer_scale_without_viewporter", &|| {
            integer_scale_without_viewporter(&vulkan)
        }),
        ("dropped_and_stale_frames", &|| {
            dropped_and_stale_frames(&vulkan)
        }),
    ];
    for (name, case) in cases {
        eprintln!("test {name} ...");
        case();
        eprintln!("test {name} ... ok");
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    println!("shm: {} cases passed", cases.len());
}
