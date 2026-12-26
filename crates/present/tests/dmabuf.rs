// HyperTK, no upstream counterpart: an integration test.
//
// hypertk-present's dmabuf paths against the in-process test compositor
// (tests/common) on the real GPU: modifier images exported as dmabufs and
// wrapped by zwp_linux_buffer_params_v1 (add per plane, create_immed),
// explicit sync (one timeline per image, imported once; acquire points 2k+1
// that the compositor waits for, release points 2k+2 that it signals when
// it replaces the buffer, the release handler woken through the syncobj
// eventfd in the event loop; a held buffer stays busy while later frames'
// acquire points signal) and implicit sync (dma-buf sync file import,
// wl_buffer.release, the acquire wait on reuse). Runs only when
// HYPERTK_TEST_REAL_GPU=1 (never several GPU tests at once); skips with a
// message when the device or the kernel lacks what a case needs.
// `harness = false`.

mod common;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{BufferInfo, Config, DmabufConfig, Event, TestServer};
use hypertk_core::EventLoop;
use hypertk_present::{PresentContext, PresentSurface, SurfaceOptions, SyncMode};
use hypertk_protocols::GlobalList;
use hypertk_vk::format::{DRM_FORMAT_MOD_LINEAR, fourcc};
use hypertk_vk::{Context, ContextOptions, DrmDevice, DrmNode, vk};
use hypertk_wayland_client::Connection;

/// The variable that enables this test.
const ENABLE: &str = "HYPERTK_TEST_REAL_GPU";

struct Gpu {
    vulkan: Context,
    node_path: PathBuf,
    node: DrmNode,
    modifiers: Vec<u64>,
}

fn dmabuf_config(gpu: &Gpu) -> DmabufConfig {
    let mut table: Vec<(u32, u64)> = gpu
        .modifiers
        .iter()
        .map(|&m| (fourcc::ARGB8888, m))
        .collect();
    table.push((fourcc::ARGB8888, DRM_FORMAT_MOD_LINEAR));
    let indices = (0..table.len() as u16).collect();
    DmabufConfig {
        table,
        main_device: gpu.node.dev_t(),
        tranches: vec![(0, indices)],
    }
}

fn connect(
    server_socket: std::os::unix::net::UnixStream,
) -> (Connection, GlobalList, EventLoop, PresentContext) {
    let conn = Connection::connect_to_fd(server_socket.into()).expect("connect");
    let globals = GlobalList::new(&conn).expect("registry");
    let event_loop = EventLoop::new().expect("event loop");
    let ctx = PresentContext::new(&conn, &globals, &event_loop).expect("present context");
    (conn, globals, event_loop, ctx)
}

fn check_buffer_creation(gpu: &Gpu, events: &[Event], buffers: usize) {
    let adds: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::ParamsAdd { .. }))
        .collect();
    assert!(adds.len() >= buffers, "one add per plane: {events:?}");
    for add in adds {
        let Event::ParamsAdd {
            stride,
            modifier,
            fd_valid,
            ..
        } = add
        else {
            unreachable!()
        };
        assert!(*fd_valid);
        assert!(*stride >= 128 * 4);
        assert!(
            gpu.modifiers.contains(modifier) || *modifier == DRM_FORMAT_MOD_LINEAR,
            "modifier {modifier:#x} from the shared set"
        );
    }
    let creates = events
        .iter()
        .filter(|e| {
            **e == Event::CreateImmed {
                width: 128,
                height: 64,
                format: fourcc::ARGB8888,
                flags: 0,
            }
        })
        .count();
    assert_eq!(creates, buffers);
}

fn explicit_sync(gpu: &Gpu) {
    if !gpu.vulkan.extensions().semaphore_sync_fd {
        println!("  skipped: explicit sync (no SYNC_FD semaphores)");
        return;
    }
    match DrmDevice::open_path(&gpu.node_path) {
        Ok(d) if d.supports_syncobj_timeline() => {}
        _ => {
            println!("  skipped: explicit sync (no syncobj timelines on the render node)");
            return;
        }
    }
    let (server, socket) = TestServer::start(Config {
        dmabuf: Some(dmabuf_config(gpu)),
        syncobj_node: Some(gpu.node_path.clone()),
        presentation: true,
        ..Default::default()
    });
    let (conn, _globals, event_loop, ctx) = connect(socket);
    assert!(ctx.capabilities().explicit_sync);
    assert_eq!(ctx.main_device(), Some(gpu.node));
    let mut ps = PresentSurface::new(
        &ctx,
        &gpu.vulkan,
        ctx.create_surface(),
        SurfaceOptions::default(),
    )
    .expect("present surface");
    assert_eq!(ps.sync_mode(), SyncMode::Explicit);
    let releases = Rc::new(Cell::new(0));
    let r = releases.clone();
    ps.set_release_handler(move || r.set(r.get() + 1));
    conn.roundtrip().unwrap();
    ps.set_logical_size(128, 64);

    // Three frames on three images, each the first point pair of its own
    // timeline: 1/2.
    for k in 0..3u64 {
        let frame = ps.acquire().unwrap().expect("free buffer");
        assert!(frame.foreign);
        assert_eq!(frame.age, 0);
        assert!(frame.image.modifier.is_some());
        common::render(&gpu.vulkan, &frame, [0.0, 1.0, 0.0, 1.0]);
        ps.present(frame, &[]).unwrap();
        let (commit, others) = server.wait_commit();
        if k == 0 {
            check_buffer_creation(gpu, &others, 3);
            assert!(others.contains(&Event::ImportTimeline));
            assert!(others.contains(&Event::SyncobjSurface));
            assert!(others.contains(&Event::SurfaceFeedback));
        }
        let Event::Commit {
            buffer,
            acquire,
            release,
            acquire_signalled,
            ..
        } = commit
        else {
            unreachable!()
        };
        assert_eq!(
            buffer,
            Some(BufferInfo::Dmabuf {
                width: 128,
                height: 64,
                format: fourcc::ARGB8888
            })
        );
        assert_eq!(acquire, Some(1));
        assert_eq!(release, Some(2));
        assert_eq!(
            acquire_signalled,
            Some(true),
            "the render signalled the acquire point"
        );
    }
    conn.roundtrip().unwrap();

    // Commits 2 and 3 released the buffers of commits 1 and 2.
    let first = ps.acquire().unwrap().expect("buffer of commit 1");
    assert_eq!(first.age, 3);
    let second = ps.acquire().unwrap().expect("buffer of commit 2");
    assert_eq!(second.age, 2);
    assert!(ps.acquire().unwrap().is_none(), "commit 3's buffer is held");
    assert_eq!(releases.get(), 0);
    drop(second);

    // Commit 4 releases commit 3's point 2: the eventfd wakes the loop.
    common::render(&gpu.vulkan, &first, [1.0, 0.0, 0.0, 1.0]);
    ps.present(first, &[]).unwrap();
    let (commit, _) = server.wait_commit();
    let Event::Commit {
        acquire, release, ..
    } = commit
    else {
        unreachable!()
    };
    // The second presentation of commit 1's image.
    assert_eq!((acquire, release), (Some(3), Some(4)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while releases.get() == 0 && Instant::now() < deadline {
        event_loop
            .dispatch(Some(Duration::from_millis(50)))
            .expect("dispatch");
    }
    assert_eq!(
        releases.get(),
        1,
        "the release handler fired from the syncobj eventfd"
    );
    // The dropped frame gave commit 2's buffer back; commit 3's is free
    // too now. The one shown longest ago comes first.
    let second = ps.acquire().unwrap().expect("buffer of commit 2");
    assert_eq!(second.age, 3);
    let third = ps.acquire().unwrap().expect("buffer of commit 3");
    assert_eq!(third.age, 2);
    drop((second, third));
    ps.release_buffers();
}

/// Regression: with a compositor that holds every buffer, a later frame's
/// signalled acquire point must not make an earlier, unreleased buffer look
/// free (it did while all images shared one timeline: point 3 signalled
/// implies point 2).
fn explicit_sync_held_buffers(gpu: &Gpu) {
    if !gpu.vulkan.extensions().semaphore_sync_fd
        || !DrmDevice::open_path(&gpu.node_path).is_ok_and(|d| d.supports_syncobj_timeline())
    {
        println!("  skipped: explicit sync held buffers");
        return;
    }
    let (server, socket) = TestServer::start(Config {
        dmabuf: Some(dmabuf_config(gpu)),
        syncobj_node: Some(gpu.node_path.clone()),
        hold_buffers: true,
        ..Default::default()
    });
    let (conn, _globals, _event_loop, ctx) = connect(socket);
    let mut ps = PresentSurface::new(
        &ctx,
        &gpu.vulkan,
        ctx.create_surface(),
        SurfaceOptions {
            buffer_count: 2,
            ..Default::default()
        },
    )
    .expect("present surface");
    assert_eq!(ps.sync_mode(), SyncMode::Explicit);
    conn.roundtrip().unwrap();
    ps.set_logical_size(128, 64);
    for _ in 0..2 {
        let frame = ps.acquire().unwrap().expect("free buffer");
        common::render(&gpu.vulkan, &frame, [0.0, 1.0, 0.0, 1.0]);
        ps.present(frame, &[]).unwrap();
        let (commit, _) = server.wait_commit();
        assert!(matches!(
            commit,
            Event::Commit {
                acquire_signalled: Some(true),
                ..
            }
        ));
    }
    conn.roundtrip().unwrap();
    assert!(
        ps.acquire().unwrap().is_none(),
        "the compositor released nothing: no buffer is free"
    );
    ps.release_buffers();
}

fn implicit_sync(gpu: &Gpu) {
    let (server, socket) = TestServer::start(Config {
        dmabuf: Some(dmabuf_config(gpu)),
        presentation: true,
        ..Default::default()
    });
    let (conn, _globals, _event_loop, ctx) = connect(socket);
    assert!(!ctx.capabilities().explicit_sync);
    let mut ps = PresentSurface::new(
        &ctx,
        &gpu.vulkan,
        ctx.create_surface(),
        SurfaceOptions {
            buffer_count: 2,
            ..Default::default()
        },
    )
    .expect("present surface");
    let expected = if gpu.vulkan.extensions().semaphore_sync_fd {
        SyncMode::Implicit
    } else {
        SyncMode::FenceWait
    };
    assert_eq!(ps.sync_mode(), expected);
    let releases = Rc::new(Cell::new(0));
    let r = releases.clone();
    ps.set_release_handler(move || r.set(r.get() + 1));
    ps.set_logical_size(128, 64);

    for k in 0..2 {
        let frame = ps.acquire().unwrap().expect("free buffer");
        assert_eq!(frame.age, 0);
        assert_eq!(frame.acquire_wait, None);
        common::render(&gpu.vulkan, &frame, [0.0, 0.0, 1.0, 1.0]);
        ps.present(frame, &[]).unwrap();
        let (commit, others) = server.wait_commit();
        if k == 0 {
            check_buffer_creation(gpu, &others, 2);
            assert!(!others.contains(&Event::ImportTimeline));
        }
        let Event::Commit {
            acquire, buffer, ..
        } = commit
        else {
            unreachable!()
        };
        assert_eq!(acquire, None);
        assert!(matches!(buffer, Some(BufferInfo::Dmabuf { .. })));
    }
    let mode = ps.sync_mode();
    eprintln!("  sync mode after the dma-buf ioctl check: {mode:?}");
    // Both buffers are held until the release events are dispatched; the
    // second commit released the first buffer (wl_buffer.release).
    assert!(ps.acquire().unwrap().is_none());
    conn.roundtrip().unwrap();
    assert_eq!(releases.get(), 1);
    let reused = ps.acquire().unwrap().expect("released buffer");
    assert_eq!(reused.age, 2);
    if mode == SyncMode::Implicit {
        assert!(
            reused.acquire_wait.is_some(),
            "the dmabuf's fences are waited for before reuse"
        );
    }
    common::render(&gpu.vulkan, &reused, [1.0, 1.0, 0.0, 1.0]);
    ps.present(reused, &[]).unwrap();
    server.wait_commit();
    ps.release_buffers();
}

fn main() {
    if std::env::var_os(ENABLE).is_none_or(|v| v != "1") {
        println!("dmabuf: skipped (set {ENABLE}=1 to run it on the real GPU)");
        return;
    }
    hypertk_core::log::init_for_tests();
    let node_path = std::fs::read_dir("/dev/dri").ok().and_then(|dir| {
        let mut nodes: Vec<PathBuf> = dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.to_string_lossy().contains("renderD"))
            .collect();
        nodes.sort();
        nodes.into_iter().next()
    });
    let Some(node_path) = node_path else {
        println!("dmabuf: skipped (no /dev/dri/renderD* node)");
        return;
    };
    let node = DrmNode::from_path(&node_path).expect("render node");
    let done = common::watchdog("dmabuf", 60);
    let vulkan = Context::new(&ContextOptions {
        application_name: "hypertk-present GPU test".into(),
        drm_node: Some(node),
        ..Default::default()
    })
    .expect("Vulkan on the real GPU");
    let exts = vulkan.extensions();
    if !(exts.dmabuf && exts.drm_format_modifier) {
        println!(
            "dmabuf: skipped ({} lacks dmabuf or modifier support)",
            vulkan.info().name
        );
        return;
    }
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::TRANSFER_SRC;
    let extent = vk::Extent2D {
        width: 128,
        height: 64,
    };
    let modifiers: Vec<u64> = vulkan
        .format_modifiers(
            vk::Format::B8G8R8A8_UNORM,
            vk::FormatFeatureFlags2::COLOR_ATTACHMENT,
        )
        .into_iter()
        .map(|m| m.modifier)
        .filter(|&m| vulkan.supports_dmabuf_image(vk::Format::B8G8R8A8_UNORM, m, usage, extent))
        .collect();
    if modifiers.is_empty() {
        println!("dmabuf: skipped (no exportable B8G8R8A8 modifier)");
        return;
    }
    eprintln!(
        "  {} on {}, modifiers {modifiers:#x?}",
        vulkan.info().name,
        node_path.display()
    );
    let gpu = Gpu {
        vulkan,
        node_path,
        node,
        modifiers,
    };
    let cases: &[(&str, &dyn Fn())] = &[
        ("explicit_sync", &|| explicit_sync(&gpu)),
        ("explicit_sync_held_buffers", &|| {
            explicit_sync_held_buffers(&gpu)
        }),
        ("implicit_sync", &|| implicit_sync(&gpu)),
    ];
    for (name, case) in cases {
        eprintln!("test {name} ...");
        case();
        eprintln!("test {name} ... ok");
    }
    gpu.vulkan.wait_idle().unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    println!("dmabuf: {} cases passed", cases.len());
}
