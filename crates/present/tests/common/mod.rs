// HyperTK, no upstream counterpart: a test compositor.
//
// A minimal compositor on HyperWM's server core (hyperwm-wayland-server),
// run on its own thread over a socketpair: wl_compositor, wl_shm (pools
// mapped and read back), zwp_linux_dmabuf_v1 v5 (default and surface
// feedback from a synthetic format table, buffer parameters, create_immed),
// wp_linux_drm_syncobj_manager_v1 (timelines imported on a render node; the
// acquire point is waited for, the release point of a commit is signalled
// when the next commit arrives, as compositors release the previous
// buffer), wp_presentation, wp_viewporter and wp_fractional_scale_v1. What
// the client sends is reported to the test thread as `Event`s.

#![allow(dead_code)]

use std::cell::RefCell;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use hypertk_present::Frame;
use hypertk_present::drm::RenderNode;
use hypertk_protocols::{
    fractional_scale_v1, linux_dmabuf_v1, linux_drm_syncobj_v1, presentation_time, viewporter,
    wayland,
};
use hyperwm_vulkan::{Context, DrmSyncobjTimeline as Syncobj, vk};
use hyperwm_wayland_server::protocol::WL_CALLBACK_INTERFACE;
use hyperwm_wayland_server::shm::ShmPool;
use hyperwm_wayland_server::{Client, Display, Global, RawArgument, Resource};

/// Points this process's Vulkan loader at lavapipe alone, as
/// `hypertk_render::testing::select_driver` does for the other crates
/// (docs/EMBEDDED.md section 3.5): `HYPERTK_TEST_VK_ICD` names the lavapipe
/// ICD file when it is set and `HYPERWM_TEST_VK_ICD` is not. Returns whether
/// lavapipe was found.
///
/// # Safety
///
/// Changes the environment: call it first in `main`, before any other
/// thread exists.
pub unsafe fn use_lavapipe() -> bool {
    if std::env::var_os(hyperwm_vulkan::testing::ICD_OVERRIDE_VARIABLE).is_none()
        && let Some(icd) = std::env::var_os("HYPERTK_TEST_VK_ICD")
    {
        // SAFETY: the caller guarantees that no other thread exists.
        unsafe { std::env::set_var(hyperwm_vulkan::testing::ICD_OVERRIDE_VARIABLE, icd) };
    }
    // SAFETY: as above.
    unsafe { hyperwm_vulkan::testing::use_lavapipe() }
}

/// The refresh period the test compositor reports.
pub const REFRESH_NS: u32 = 16_666_667;

/// The dmabuf part of the configuration.
#[derive(Clone, Debug)]
pub struct DmabufConfig {
    /// The format table: fourcc and modifier per entry.
    pub table: Vec<(u32, u64)>,
    /// `main_device` (and every tranche's target device).
    pub main_device: u64,
    /// Tranches: flags and indices into the table.
    pub tranches: Vec<(u32, Vec<u16>)>,
}

/// What the test compositor offers.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub dmabuf: Option<DmabufConfig>,
    /// `wp_linux_drm_syncobj_manager_v1`, importing timelines on this node.
    pub syncobj_node: Option<PathBuf>,
    pub presentation: bool,
    pub viewporter: bool,
    /// `wp_fractional_scale_v1.preferred_scale` sent on creation.
    pub fractional_scale: Option<u32>,
    /// `wl_surface.preferred_buffer_scale` sent on creation.
    pub preferred_buffer_scale: Option<i32>,
    /// Release a `wl_buffer` right after its commit was read (a copying
    /// compositor); else when the next commit arrives.
    pub release_at_commit: bool,
    /// Never release a buffer (neither `wl_buffer.release` nor release
    /// points): a compositor that keeps showing every buffer.
    pub hold_buffers: bool,
}

/// A buffer as the test compositor saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BufferInfo {
    Shm {
        width: i32,
        height: i32,
        stride: i32,
        format: u32,
        /// The first and the last pixel's bytes.
        first: [u8; 4],
        last: [u8; 4],
    },
    Dmabuf {
        width: i32,
        height: i32,
        format: u32,
    },
}

/// What the client sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    ShmPool {
        size: i32,
    },
    ShmBuffer {
        width: i32,
        height: i32,
        stride: i32,
        format: u32,
    },
    SurfaceFeedback,
    ParamsAdd {
        plane: u32,
        offset: u32,
        stride: u32,
        modifier: u64,
        fd_valid: bool,
    },
    CreateImmed {
        width: i32,
        height: i32,
        format: u32,
        flags: u32,
    },
    ImportTimeline,
    SyncobjSurface,
    Viewport,
    FractionalScale,
    Commit {
        buffer: Option<BufferInfo>,
        damage: Vec<[i32; 4]>,
        buffer_scale: i32,
        destination: Option<(i32, i32)>,
        acquire: Option<u64>,
        release: Option<u64>,
        /// Whether the acquire point signalled within 5 s.
        acquire_signalled: Option<bool>,
        frame_callbacks: usize,
        presentation_feedbacks: usize,
    },
}

/// Data a buffer resource carries.
#[derive(Clone)]
enum BufferData {
    Shm {
        pool: Rc<RefCell<ShmPool>>,
        offset: i32,
        width: i32,
        height: i32,
        stride: i32,
        format: u32,
    },
    Dmabuf {
        width: i32,
        height: i32,
        format: u32,
    },
}

#[derive(Default)]
struct SurfaceState {
    pending_buffer: Option<Resource>,
    attached: bool,
    damage: Vec<[i32; 4]>,
    buffer_scale: i32,
    destination: Option<(i32, i32)>,
    acquire: Option<(Rc<Syncobj>, u64)>,
    release: Option<(Rc<Syncobj>, u64)>,
    frame_callbacks: Vec<u32>,
    feedbacks: Vec<Resource>,
    client: Option<Client>,
    /// What to release when the next commit arrives.
    previous_buffer: Option<Resource>,
    previous_release: Option<(Rc<Syncobj>, u64)>,
    commits: u32,
}

struct Server {
    config: Config,
    events: mpsc::Sender<Event>,
    surface: RefCell<SurfaceState>,
    drm: Option<RenderNode>,
}

impl Server {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

fn memfd_with(bytes: &[u8]) -> OwnedFd {
    let fd = rustix::fs::memfd_create("table", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    rustix::io::write(&fd, bytes).expect("write table");
    fd
}

fn send_feedback(resource: &Resource, config: &DmabufConfig) {
    let mut table = Vec::new();
    for &(format, modifier) in &config.table {
        table.extend_from_slice(&format.to_ne_bytes());
        table.extend_from_slice(&0u32.to_ne_bytes());
        table.extend_from_slice(&modifier.to_ne_bytes());
    }
    let fd = memfd_with(&table);
    let device = config.main_device.to_ne_bytes().to_vec();
    // format_table(fd, size)
    resource.post_event(
        1,
        vec![
            RawArgument::Fd(fd.as_raw_fd()),
            RawArgument::Uint(table.len() as u32),
        ],
    );
    // main_device
    resource.post_event(2, vec![RawArgument::Array(device.clone())]);
    for (flags, indices) in &config.tranches {
        resource.post_event(4, vec![RawArgument::Array(device.clone())]);
        let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_ne_bytes()).collect();
        resource.post_event(5, vec![RawArgument::Array(bytes)]);
        resource.post_event(6, vec![RawArgument::Uint(*flags)]);
        resource.post_event(3, vec![]);
    }
    // done
    resource.post_event(0, vec![]);
}

fn read_pixel(pool: &ShmPool, offset: usize) -> [u8; 4] {
    assert!(offset + 4 <= pool.len());
    let mut px = [0u8; 4];
    // SAFETY: the pool maps at least `offset + 4` bytes (checked above);
    // the client wrote them before the commit.
    unsafe { std::ptr::copy_nonoverlapping(pool.data().add(offset), px.as_mut_ptr(), 4) };
    px
}

fn commit(server: &Rc<Server>, surface: &Resource) {
    let mut s = server.surface.borrow_mut();
    s.commits += 1;
    let commit_index = s.commits;
    let client = surface.client().expect("client");

    // The previous buffer is released now (it was replaced).
    if !server.config.release_at_commit && !server.config.hold_buffers {
        if let Some(previous) = s.previous_buffer.take()
            && s.attached
            && previous.is_alive()
        {
            previous.post_event(0, vec![]);
        }
        if s.attached
            && let Some((timeline, point)) = s.previous_release.take()
        {
            timeline.signal(point).expect("signal release point");
        }
    }

    let buffer = if s.attached {
        s.pending_buffer.clone()
    } else {
        None
    };
    let info = buffer
        .as_ref()
        .and_then(|b| b.user_data::<BufferData>())
        .map(|data| match data {
            BufferData::Shm {
                pool,
                offset,
                width,
                height,
                stride,
                format,
            } => {
                let pool = pool.borrow();
                let first = read_pixel(&pool, offset as usize);
                let last_offset = offset as usize
                    + (height as usize - 1) * stride as usize
                    + (width as usize - 1) * 4;
                let last = read_pixel(&pool, last_offset);
                BufferInfo::Shm {
                    width,
                    height,
                    stride,
                    format,
                    first,
                    last,
                }
            }
            BufferData::Dmabuf {
                width,
                height,
                format,
            } => BufferInfo::Dmabuf {
                width,
                height,
                format,
            },
        });

    let acquire = s.acquire.take();
    let release = s.release.take();
    let acquire_signalled = acquire.as_ref().map(|(timeline, point)| {
        timeline
            .wait(*point, Some(Duration::from_secs(5)))
            .expect("wait for the acquire point")
    });

    // Presentation feedback, then frame callbacks.
    let presented_ns = 1_000_000_000u64 + u64::from(commit_index) * u64::from(REFRESH_NS);
    let feedbacks = std::mem::take(&mut s.feedbacks);
    let feedback_count = feedbacks.len();
    for feedback in feedbacks {
        let seconds = presented_ns / 1_000_000_000;
        feedback.post_event(
            1,
            vec![
                RawArgument::Uint((seconds >> 32) as u32),
                RawArgument::Uint(seconds as u32),
                RawArgument::Uint((presented_ns % 1_000_000_000) as u32),
                RawArgument::Uint(REFRESH_NS),
                RawArgument::Uint(0),
                RawArgument::Uint(commit_index),
                RawArgument::Uint(0x1),
            ],
        );
        feedback.destroy();
    }
    let callbacks = std::mem::take(&mut s.frame_callbacks);
    let callback_count = callbacks.len();
    for id in callbacks {
        let callback = Resource::create(&client, &WL_CALLBACK_INTERFACE, 1, id).expect("callback");
        callback.post_event(
            0,
            vec![RawArgument::Uint((presented_ns / 1_000_000) as u32)],
        );
        callback.destroy();
    }

    server.send(Event::Commit {
        buffer: info,
        damage: std::mem::take(&mut s.damage),
        buffer_scale: s.buffer_scale,
        destination: s.destination,
        acquire: acquire.as_ref().map(|(_, p)| *p),
        release: release.as_ref().map(|(_, p)| *p),
        acquire_signalled,
        frame_callbacks: callback_count,
        presentation_feedbacks: feedback_count,
    });

    if server.config.hold_buffers {
        // Kept forever.
    } else if server.config.release_at_commit {
        if let Some(b) = buffer.as_ref()
            && release.is_none()
        {
            b.post_event(0, vec![]);
        }
        if let Some((timeline, point)) = release.as_ref() {
            timeline.signal(*point).expect("signal release point");
        }
    } else if s.attached {
        s.previous_buffer = buffer;
        s.previous_release = release;
    }
    s.attached = false;
}

fn surface_dispatch(
    server: &Rc<Server>,
    resource: &Resource,
    opcode: u16,
    mut args: hyperwm_wayland_server::Args,
) {
    match opcode {
        // destroy
        0 => resource.destroy(),
        // attach(buffer, x, y)
        1 => {
            let buffer = args.object();
            let mut s = server.surface.borrow_mut();
            s.pending_buffer = buffer;
            s.attached = true;
        }
        // damage / damage_buffer
        2 | 9 => {
            let rect = [args.int(), args.int(), args.int(), args.int()];
            server.surface.borrow_mut().damage.push(rect);
        }
        // frame(new_id)
        3 => {
            let id = args.new_id();
            server.surface.borrow_mut().frame_callbacks.push(id);
        }
        // commit
        6 => commit(server, resource),
        // set_buffer_scale
        8 => server.surface.borrow_mut().buffer_scale = args.int(),
        _ => {}
    }
}

fn destroy_on_zero(resource: &Resource, opcode: u16) {
    if opcode == 0 {
        resource.destroy();
    }
}

fn create_globals(display: &Display, server: &Rc<Server>) -> Vec<Global> {
    let mut globals = Vec::new();

    let srv = server.clone();
    globals.push(
        Global::create(
            display,
            &wayland::WL_COMPOSITOR_INTERFACE,
            6,
            move |client, version, id| {
                let compositor =
                    Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                        .expect("compositor");
                let srv = srv.clone();
                compositor.set_dispatcher(move |resource, opcode, mut args| {
                    if opcode != 0 {
                        return;
                    }
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let surface = Resource::create(
                        &client,
                        &wayland::WL_SURFACE_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("surface");
                    srv.surface.borrow_mut().client = Some(client);
                    srv.surface.borrow_mut().buffer_scale = 1;
                    if let Some(scale) = srv.config.preferred_buffer_scale {
                        surface.post_event(2, vec![RawArgument::Int(scale)]);
                    }
                    let srv = srv.clone();
                    surface.set_dispatcher(move |r, op, a| surface_dispatch(&srv, r, op, a));
                });
            },
        )
        .expect("compositor global"),
    );

    let srv = server.clone();
    globals.push(
        Global::create(
            display,
            &wayland::WL_SHM_INTERFACE,
            1,
            move |client, version, id| {
                let shm =
                    Resource::create(client, &wayland::WL_SHM_INTERFACE, version, id).expect("shm");
                shm.post_event(0, vec![RawArgument::Uint(0)]);
                shm.post_event(0, vec![RawArgument::Uint(1)]);
                let srv = srv.clone();
                shm.set_dispatcher(move |resource, opcode, mut args| {
                    if opcode != 0 {
                        return;
                    }
                    let id = args.new_id();
                    let fd = args.fd();
                    let size = args.int();
                    srv.send(Event::ShmPool { size });
                    let pool = Rc::new(RefCell::new(
                        ShmPool::map(fd, size as usize).expect("map pool"),
                    ));
                    let client = resource.client().expect("client");
                    let pool_resource = Resource::create(
                        &client,
                        &wayland::WL_SHM_POOL_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("pool");
                    let srv = srv.clone();
                    pool_resource.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => {
                            let id = args.new_id();
                            let (offset, width, height, stride, format) =
                                (args.int(), args.int(), args.int(), args.int(), args.uint());
                            srv.send(Event::ShmBuffer {
                                width,
                                height,
                                stride,
                                format,
                            });
                            let client = resource.client().expect("client");
                            let buffer =
                                Resource::create(&client, &wayland::WL_BUFFER_INTERFACE, 1, id)
                                    .expect("buffer");
                            buffer.set_user_data(Some(Box::new(BufferData::Shm {
                                pool: pool.clone(),
                                offset,
                                width,
                                height,
                                stride,
                                format,
                            })));
                            buffer.set_dispatcher(|r, op, _| destroy_on_zero(r, op));
                        }
                        1 => resource.destroy(),
                        2 => {
                            let size = args.int();
                            let _ = pool.borrow_mut().resize(size as usize);
                        }
                        _ => {}
                    });
                });
            },
        )
        .expect("shm global"),
    );

    if let Some(dmabuf) = server.config.dmabuf.clone() {
        let srv = server.clone();
        globals.push(
            Global::create(
                display,
                &linux_dmabuf_v1::ZWP_LINUX_DMABUF_V1_INTERFACE,
                5,
                move |client, version, id| {
                    let global = Resource::create(
                        client,
                        &linux_dmabuf_v1::ZWP_LINUX_DMABUF_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("dmabuf");
                    let srv = srv.clone();
                    let config = dmabuf.clone();
                    global.set_dispatcher(move |resource, opcode, mut args| {
                        let client = resource.client().expect("client");
                        match opcode {
                            0 => resource.destroy(),
                            // create_params
                            1 => {
                                let id = args.new_id();
                                let params = Resource::create(
                                    &client,
                                    &linux_dmabuf_v1::ZWP_LINUX_BUFFER_PARAMS_V1_INTERFACE,
                                    resource.version(),
                                    id,
                                )
                                .expect("params");
                                let srv = srv.clone();
                                params.set_dispatcher(
                                    move |resource, opcode, mut args| match opcode {
                                        0 => resource.destroy(),
                                        1 => {
                                            let fd = args.fd();
                                            let (plane, offset, stride, hi, lo) = (
                                                args.uint(),
                                                args.uint(),
                                                args.uint(),
                                                args.uint(),
                                                args.uint(),
                                            );
                                            let fd_valid = rustix::fs::fstat(fd.as_fd()).is_ok();
                                            srv.send(Event::ParamsAdd {
                                                plane,
                                                offset,
                                                stride,
                                                modifier: (u64::from(hi) << 32) | u64::from(lo),
                                                fd_valid,
                                            });
                                        }
                                        3 => {
                                            let id = args.new_id();
                                            let (width, height, format, flags) =
                                                (args.int(), args.int(), args.uint(), args.uint());
                                            srv.send(Event::CreateImmed {
                                                width,
                                                height,
                                                format,
                                                flags,
                                            });
                                            let client = resource.client().expect("client");
                                            let buffer = Resource::create(
                                                &client,
                                                &wayland::WL_BUFFER_INTERFACE,
                                                1,
                                                id,
                                            )
                                            .expect("buffer");
                                            buffer.set_user_data(Some(Box::new(
                                                BufferData::Dmabuf {
                                                    width,
                                                    height,
                                                    format,
                                                },
                                            )));
                                            buffer
                                                .set_dispatcher(|r, op, _| destroy_on_zero(r, op));
                                        }
                                        _ => {}
                                    },
                                );
                            }
                            // get_default_feedback, get_surface_feedback
                            2 | 3 => {
                                let id = args.new_id();
                                if opcode == 3 {
                                    srv.send(Event::SurfaceFeedback);
                                }
                                let feedback = Resource::create(
                                    &client,
                                    &linux_dmabuf_v1::ZWP_LINUX_DMABUF_FEEDBACK_V1_INTERFACE,
                                    resource.version(),
                                    id,
                                )
                                .expect("feedback");
                                feedback.set_dispatcher(|r, op, _| destroy_on_zero(r, op));
                                send_feedback(&feedback, &config);
                            }
                            _ => {}
                        }
                    });
                },
            )
            .expect("dmabuf global"),
        );
    }

    if server.drm.is_some() {
        let srv = server.clone();
        globals.push(
            Global::create(
                display,
                &linux_drm_syncobj_v1::WP_LINUX_DRM_SYNCOBJ_MANAGER_V1_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &linux_drm_syncobj_v1::WP_LINUX_DRM_SYNCOBJ_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("syncobj manager");
                    let srv = srv.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| {
                        let client = resource.client().expect("client");
                        match opcode {
                            0 => resource.destroy(),
                            // get_surface(new_id, surface)
                            1 => {
                                let id = args.new_id();
                                srv.send(Event::SyncobjSurface);
                                let object = Resource::create(
                                    &client,
                                    &linux_drm_syncobj_v1::WP_LINUX_DRM_SYNCOBJ_SURFACE_V1_INTERFACE,
                                    1,
                                    id,
                                )
                                .expect("syncobj surface");
                                let srv = srv.clone();
                                object.set_dispatcher(move |resource, opcode, mut args| match opcode {
                                    0 => resource.destroy(),
                                    1 | 2 => {
                                        let timeline = args.object().expect("timeline");
                                        let point = (u64::from(args.uint()) << 32) | u64::from(args.uint());
                                        let syncobj: Rc<Syncobj> = timeline.user_data().expect("imported timeline");
                                        let mut s = srv.surface.borrow_mut();
                                        if opcode == 1 {
                                            s.acquire = Some((syncobj, point));
                                        } else {
                                            s.release = Some((syncobj, point));
                                        }
                                    }
                                    _ => {}
                                });
                            }
                            // import_timeline(new_id, fd)
                            2 => {
                                let id = args.new_id();
                                let fd = args.fd();
                                srv.send(Event::ImportTimeline);
                                let syncobj = Syncobj::import(srv.drm.as_ref().expect("render node").fd(), fd.as_fd())
                                    .expect("import the client's timeline");
                                let object = Resource::create(
                                    &client,
                                    &linux_drm_syncobj_v1::WP_LINUX_DRM_SYNCOBJ_TIMELINE_V1_INTERFACE,
                                    1,
                                    id,
                                )
                                .expect("timeline");
                                object.set_user_data(Some(Box::new(Rc::new(syncobj))));
                                object.set_dispatcher(|r, op, _| destroy_on_zero(r, op));
                            }
                            _ => {}
                        }
                    });
                },
            )
            .expect("syncobj global"),
        );
    }

    if server.config.presentation {
        let srv = server.clone();
        globals.push(
            Global::create(
                display,
                &presentation_time::WP_PRESENTATION_INTERFACE,
                1,
                move |client, version, id| {
                    let presentation = Resource::create(
                        client,
                        &presentation_time::WP_PRESENTATION_INTERFACE,
                        version,
                        id,
                    )
                    .expect("presentation");
                    // clock_id(CLOCK_MONOTONIC)
                    presentation
                        .post_event(0, vec![RawArgument::Uint(libc::CLOCK_MONOTONIC as u32)]);
                    let srv = srv.clone();
                    presentation.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => resource.destroy(),
                        // feedback(surface, new_id)
                        1 => {
                            let _surface = args.object();
                            let id = args.new_id();
                            let client = resource.client().expect("client");
                            let feedback = Resource::create(
                                &client,
                                &presentation_time::WP_PRESENTATION_FEEDBACK_INTERFACE,
                                1,
                                id,
                            )
                            .expect("feedback");
                            srv.surface.borrow_mut().feedbacks.push(feedback);
                        }
                        _ => {}
                    });
                },
            )
            .expect("presentation global"),
        );
    }

    if server.config.viewporter {
        let srv = server.clone();
        globals.push(
            Global::create(
                display,
                &viewporter::WP_VIEWPORTER_INTERFACE,
                1,
                move |client, version, id| {
                    let viewporter =
                        Resource::create(client, &viewporter::WP_VIEWPORTER_INTERFACE, version, id)
                            .expect("viewporter");
                    let srv = srv.clone();
                    viewporter.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => resource.destroy(),
                        1 => {
                            let id = args.new_id();
                            srv.send(Event::Viewport);
                            let client = resource.client().expect("client");
                            let viewport = Resource::create(
                                &client,
                                &viewporter::WP_VIEWPORT_INTERFACE,
                                1,
                                id,
                            )
                            .expect("viewport");
                            let srv = srv.clone();
                            viewport.set_dispatcher(
                                move |resource, opcode, mut args| match opcode {
                                    0 => resource.destroy(),
                                    2 => {
                                        let size = (args.int(), args.int());
                                        srv.surface.borrow_mut().destination = Some(size);
                                    }
                                    _ => {}
                                },
                            );
                        }
                        _ => {}
                    });
                },
            )
            .expect("viewporter global"),
        );
    }

    if let Some(scale) = server.config.fractional_scale {
        let srv = server.clone();
        globals.push(
            Global::create(
                display,
                &fractional_scale_v1::WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &fractional_scale_v1::WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("fractional scale manager");
                    let srv = srv.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => resource.destroy(),
                        1 => {
                            let id = args.new_id();
                            srv.send(Event::FractionalScale);
                            let client = resource.client().expect("client");
                            let object = Resource::create(
                                &client,
                                &fractional_scale_v1::WP_FRACTIONAL_SCALE_V1_INTERFACE,
                                1,
                                id,
                            )
                            .expect("fractional scale");
                            object.post_event(0, vec![RawArgument::Uint(scale)]);
                            object.set_dispatcher(|r, op, _| destroy_on_zero(r, op));
                        }
                        _ => {}
                    });
                },
            )
            .expect("fractional scale global"),
        );
    }
    globals
}

/// A running test compositor.
pub struct TestServer {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    pub events: mpsc::Receiver<Event>,
}

impl TestServer {
    /// Starts the compositor on a thread; returns it and the client's end.
    pub fn start(config: Config) -> (TestServer, UnixStream) {
        let (client, server_socket) = UnixStream::pair().expect("socketpair");
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let thread = {
            let stop = stop.clone();
            thread::spawn(move || {
                let drm = config
                    .syncobj_node
                    .as_ref()
                    .map(|p| RenderNode::open_path(p).expect("open the render node"));
                let server = Rc::new(Server {
                    config,
                    events: tx,
                    surface: RefCell::new(SurfaceState::default()),
                    drm,
                });
                let display = Display::create().expect("display");
                let _globals = create_globals(&display, &server);
                let _client = display.create_client(server_socket.into()).expect("client");
                let event_loop = display.get_event_loop();
                while !stop.load(Ordering::SeqCst) {
                    event_loop.dispatch(10).expect("server dispatch");
                    display.flush_clients();
                }
            })
        };
        (
            TestServer {
                stop,
                thread: Some(thread),
                events: rx,
            },
            client,
        )
    }

    /// Every event received so far.
    pub fn drain(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// The next commit, waiting up to 5 s (other events are returned too).
    pub fn wait_commit(&self) -> (Event, Vec<Event>) {
        let mut others = Vec::new();
        loop {
            match self.events.recv_timeout(Duration::from_secs(5)) {
                Ok(e @ Event::Commit { .. }) => return (e, others),
                Ok(e) => others.push(e),
                Err(e) => panic!("no commit from the client: {e}"),
            }
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Aborts the process when the test runs longer than `seconds`.
pub fn watchdog(name: &'static str, seconds: u64) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let d = done.clone();
    thread::spawn(move || {
        for _ in 0..seconds * 10 {
            thread::sleep(Duration::from_millis(100));
            if d.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("{name}: test hung for {seconds} s");
        std::process::abort();
    });
    done
}

/// Clears the frame's image to `color` and signals its semaphore.
pub fn render(ctx: &Context, frame: &Frame, color: [f32; 4]) {
    let device = ctx.device();
    let pool = hyperwm_vulkan::CommandPool::new(ctx, ctx.graphics_queue().family()).expect("pool");
    let cmd = pool.allocate().expect("command buffer");
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    let to_general = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_stage_mask(vk::PipelineStageFlags2::CLEAR)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .old_layout(frame.old_layout)
        .new_layout(vk::ImageLayout::GENERAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(frame.image.raw)
        .subresource_range(range)];
    // SAFETY: recording a fresh command buffer; the image is the frame's.
    unsafe {
        device
            .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
            .unwrap();
        device.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&to_general),
        );
        device.cmd_clear_color_image(
            cmd,
            frame.image.raw,
            vk::ImageLayout::GENERAL,
            &vk::ClearColorValue { float32: color },
            &[range],
        );
        device.end_command_buffer(cmd).unwrap();
    }
    let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
    let signal = [vk::SemaphoreSubmitInfo::default()
        .semaphore(frame.render_done)
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
    let wait: Vec<_> = frame
        .acquire_wait
        .iter()
        .map(|&s| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(s)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        })
        .collect();
    let submit = [vk::SubmitInfo2::default()
        .command_buffer_infos(&cmds)
        .wait_semaphore_infos(&wait)
        .signal_semaphore_infos(&signal)];
    let fence = hyperwm_vulkan::Fence::new(ctx, false).unwrap();
    ctx.graphics_queue()
        .submit(&submit, fence.raw)
        .expect("submit");
    // The pool must outlive the submission.
    fence.wait(Some(Duration::from_secs(10))).unwrap();
}
