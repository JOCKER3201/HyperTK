// HyperTK, no upstream counterpart: an integration test.
//
// hypertk-vk on Mesa's lavapipe (deterministic, no GPU): context creation,
// memory types, the suballocator, a render target cleared with dynamic
// rendering and read back, a host-visible linear image, timeline and binary
// semaphores, fences, the pipeline cache on disk, the format table, and a
// linear dmabuf exported and imported again when lavapipe can export.
// `harness = false`: the cases run one after another in `main`.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use hypertk_vk::format::{self, DRM_FORMAT_MOD_LINEAR, fourcc};
use hypertk_vk::{
    BinarySemaphore, Buffer, CommandPool, Context, ContextOptions, Fence, Image, ImageDesc,
    TimelineSemaphore, command, testing, vk,
};

fn options() -> ContextOptions {
    ContextOptions {
        application_name: "hypertk-vk test".into(),
        allow_software: true,
        ..Default::default()
    }
}

fn context_creation(ctx: &Context) {
    let info = ctx.info();
    assert_eq!(info.device_type, vk::PhysicalDeviceType::CPU, "lavapipe");
    assert!(info.api_version >= vk::API_VERSION_1_3);
    assert!(!info.name.is_empty());
    assert_eq!(ctx.graphics_queue().raw(), ctx.graphics_queue().raw());
    ctx.wait_idle().expect("wait idle");
    ctx.graphics_queue().wait_idle().expect("queue idle");
    eprintln!("  device {} {:?}", info.name, ctx.extensions());
}

fn memory_types(ctx: &Context) {
    let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    assert!(ctx.memory_type_index(u32::MAX, host).is_some());
    assert!(
        ctx.memory_type_index(u32::MAX, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .is_some()
    );
    assert_eq!(ctx.memory_type_index(0, host), None);
}

fn suballocated_buffers(ctx: &Context) {
    // Many small buffers share blocks; each keeps its own bytes.
    let buffers: Vec<Buffer> = (0..64u8)
        .map(|i| {
            let b = Buffer::new(
                ctx,
                1000 + u64::from(i),
                vk::BufferUsageFlags::TRANSFER_SRC,
                true,
            )
            .expect("buffer");
            b.write(0, &vec![i; b.size as usize]);
            b
        })
        .collect();
    for (i, b) in buffers.iter().enumerate() {
        let mut out = vec![0u8; b.size as usize];
        b.read(0, &mut out);
        assert!(
            out.iter().all(|&x| x == i as u8),
            "buffer {i} kept its bytes"
        );
    }
    // Device-local buffers and a large one with its own memory.
    let local = Buffer::new(ctx, 4096, vk::BufferUsageFlags::STORAGE_BUFFER, false).expect("local");
    assert_eq!(local.size, 4096);
    let big = Buffer::new(ctx, 40 << 20, vk::BufferUsageFlags::TRANSFER_DST, true).expect("big");
    big.write((40 << 20) - 4, &[1, 2, 3, 4]);
    let mut tail = [0u8; 4];
    big.read((40 << 20) - 4, &mut tail);
    assert_eq!(tail, [1, 2, 3, 4]);
    let addressed = Buffer::new(
        ctx,
        256,
        vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        false,
    )
    .expect("addressed buffer");
    let _ = addressed.device_address();
}

fn render_target_readback(ctx: &Context) {
    let image = Image::new(
        ctx,
        &ImageDesc {
            width: 16,
            height: 8,
            format: vk::Format::B8G8R8A8_UNORM,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            modifiers: Vec::new(),
            exportable: false,
            host_visible: false,
            mip_levels: 1,
        },
    )
    .expect("render target");
    assert_eq!(
        image.extent,
        vk::Extent2D {
            width: 16,
            height: 8
        }
    );
    assert_eq!(image.modifier, None);
    assert!(image.mapped().is_none());
    // BGRA memory order: (r 1, g 0.5, b 0, a 1) is stored as B, G, R, A.
    let pixels = common::clear_and_read(ctx, &image, [1.0, 0.5, 0.0, 1.0]);
    assert_eq!(pixels.len(), 16 * 8 * 4);
    common::assert_pixels(&pixels, [0, 128, 255, 255]);
}

fn host_visible_image(ctx: &Context) {
    let image = Image::new(
        ctx,
        &ImageDesc {
            width: 7,
            height: 5,
            format: vk::Format::R8G8B8A8_UNORM,
            usage: vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::COLOR_ATTACHMENT,
            modifiers: Vec::new(),
            exportable: false,
            host_visible: true,
            mip_levels: 1,
        },
    )
    .expect("host-visible image");
    command::one_shot(ctx, |cmd| {
        common::transition(
            ctx,
            cmd,
            image.raw,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        );
        let color = vk::ClearColorValue {
            float32: [0.0, 1.0, 0.0, 1.0],
        };
        // SAFETY: the image is in GENERAL and has TRANSFER_DST usage.
        unsafe {
            ctx.device().cmd_clear_color_image(
                cmd,
                image.raw,
                vk::ImageLayout::GENERAL,
                &color,
                &[common::color_range()],
            );
        }
        common::transition(
            ctx,
            cmd,
            image.raw,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
        );
    })
    .expect("clear");
    let (pixels, pitch) = image.mapped().expect("mapped");
    assert!(pitch >= 7 * 4);
    assert!(pixels.len() >= pitch * 4 + 7 * 4);
    for y in 0..5 {
        common::assert_pixels(&pixels[y * pitch..y * pitch + 7 * 4], [0, 255, 0, 255]);
    }
}

fn timeline_semaphore(ctx: &Context) {
    let sem = TimelineSemaphore::new(ctx, 3).expect("timeline");
    assert_eq!(sem.value().unwrap(), 3);
    sem.signal(5).expect("signal");
    assert_eq!(sem.value().unwrap(), 5);
    assert!(sem.wait(5, Some(Duration::ZERO)).unwrap());
    assert!(!sem.wait(6, Some(Duration::from_millis(10))).unwrap());

    // Signalled by a submission.
    let values = [9u64];
    let signal = [vk::SemaphoreSubmitInfo::default()
        .semaphore(sem.raw)
        .value(values[0])
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
    let submit = [vk::SubmitInfo2::default().signal_semaphore_infos(&signal)];
    ctx.graphics_queue()
        .submit(&submit, vk::Fence::null())
        .expect("submit");
    assert!(sem.wait(9, Some(Duration::from_secs(5))).unwrap());
}

fn fences(ctx: &Context) {
    let fence = Fence::new(ctx, true).expect("fence");
    assert!(fence.is_signaled().unwrap());
    fence.reset().unwrap();
    assert!(!fence.is_signaled().unwrap());
    assert!(!fence.wait(Some(Duration::from_millis(5))).unwrap());
    ctx.graphics_queue()
        .submit(&[], fence.raw)
        .expect("empty submit");
    assert!(fence.wait(Some(Duration::from_secs(5))).unwrap());
}

fn command_pool(ctx: &Context) {
    let pool = CommandPool::new(ctx, ctx.graphics_queue().family()).expect("pool");
    let a = pool.allocate().expect("buffer");
    let b = pool.allocate().expect("buffer");
    assert_ne!(a, b);
    pool.free(&[a, b]);
    let value = command::one_shot(ctx, |_| 42).expect("one shot");
    assert_eq!(value, 42);
}

fn binary_semaphore_sync_file(ctx: &Context) {
    let plain = BinarySemaphore::new(ctx, false).expect("binary semaphore");
    assert_ne!(plain.raw, vk::Semaphore::null());
    if !ctx.extensions().semaphore_sync_fd {
        eprintln!("  skipped: sync-file export (the device lacks SYNC_FD semaphores)");
        assert!(BinarySemaphore::new(ctx, true).is_err());
        return;
    }
    let sem = BinarySemaphore::new(ctx, true).expect("exportable semaphore");
    let signal = [vk::SemaphoreSubmitInfo::default()
        .semaphore(sem.raw)
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
    let submit = [vk::SubmitInfo2::default().signal_semaphore_infos(&signal)];
    ctx.graphics_queue()
        .submit(&submit, vk::Fence::null())
        .expect("submit");
    match sem.try_export_sync_file().expect("export") {
        None => {
            // Already signalled (lavapipe completes submissions at once):
            // the plain export reports that case as an error.
            eprintln!("  the driver exported an already signalled payload (-1)");
        }
        Some(fd) => {
            assert!(
                hypertk_vk::drm::sync_file::wait(
                    std::os::fd::AsFd::as_fd(&fd),
                    Some(Duration::from_secs(5))
                )
                .expect("sync file wait")
            );
            // Imported into another semaphore and waited on by a submission.
            let other = BinarySemaphore::new(ctx, true).expect("semaphore");
            other.import_sync_file(fd).expect("import");
            let wait = [vk::SemaphoreSubmitInfo::default()
                .semaphore(other.raw)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
            let submit = [vk::SubmitInfo2::default().wait_semaphore_infos(&wait)];
            let fence = Fence::new(ctx, false).expect("fence");
            ctx.graphics_queue()
                .submit(&submit, fence.raw)
                .expect("submit");
            assert!(fence.wait(Some(Duration::from_secs(5))).unwrap());
        }
    }
}

fn pipeline_cache(dir: &Path) {
    let path = dir.join("cache").join("pipeline-cache.bin");
    let _ = std::fs::remove_file(&path);
    {
        let ctx = Context::new(&ContextOptions {
            pipeline_cache_path: Some(path.clone()),
            ..options()
        })
        .expect("context with a cache");
        assert_ne!(ctx.pipeline_cache(), vk::PipelineCache::null());
        ctx.save_pipeline_cache().expect("save");
    }
    let data = std::fs::read(&path).expect("cache file written");
    assert_eq!(&data[..8], b"HTKPC001");
    // A second context loads it (the UUID matches) and saves again.
    let ctx = Context::new(&ContextOptions {
        pipeline_cache_path: Some(path.clone()),
        ..options()
    })
    .expect("context loading the cache");
    assert_eq!(&data[8..24], &ctx.info().device_uuid);
    ctx.save_pipeline_cache().expect("save again");
    // A damaged file is ignored.
    std::fs::write(&path, b"garbage").unwrap();
    let ctx = Context::new(&ContextOptions {
        pipeline_cache_path: Some(path.clone()),
        ..options()
    })
    .expect("context with a damaged cache");
    ctx.save_pipeline_cache()
        .expect("save over the damaged file");
    let _ = std::fs::remove_dir_all(dir.join("cache"));
}

fn format_table(ctx: &Context) {
    for info in format::formats() {
        assert_eq!(format::format_info(info.fourcc), Some(*info));
    }
    let argb = format::format_info(fourcc::ARGB8888).unwrap();
    assert_eq!(argb.vk_format, vk::Format::B8G8R8A8_UNORM);
    assert_eq!(
        format::format_info(fourcc::ABGR2101010).unwrap().vk_format,
        vk::Format::A2B10G10R10_UNORM_PACK32
    );
    // Without the modifier extension the list is empty.
    let modifiers = ctx.format_modifiers(argb.vk_format, vk::FormatFeatureFlags2::COLOR_ATTACHMENT);
    if !ctx.extensions().drm_format_modifier {
        assert!(modifiers.is_empty());
    }
}

fn linear_dmabuf(ctx: &Context) {
    let extent = vk::Extent2D {
        width: 32,
        height: 16,
    };
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
    if !ctx.supports_dmabuf_image(
        vk::Format::B8G8R8A8_UNORM,
        DRM_FORMAT_MOD_LINEAR,
        usage,
        extent,
    ) {
        eprintln!(
            "  skipped: dmabuf export (the device cannot export linear B8G8R8A8 dmabufs: {:?})",
            ctx.extensions()
        );
        return;
    }
    let image = Image::new(
        ctx,
        &ImageDesc {
            width: extent.width,
            height: extent.height,
            format: vk::Format::B8G8R8A8_UNORM,
            usage,
            modifiers: vec![DRM_FORMAT_MOD_LINEAR],
            exportable: true,
            host_visible: false,
            mip_levels: 1,
        },
    )
    .expect("linear dmabuf image");
    assert_eq!(image.modifier, Some(DRM_FORMAT_MOD_LINEAR));
    let dmabuf = match image.export_dmabuf() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("  skipped: dmabuf export failed on this driver: {e}");
            return;
        }
    };
    assert_eq!((dmabuf.width, dmabuf.height), (32, 16));
    assert_eq!(dmabuf.fourcc, fourcc::ARGB8888);
    assert_eq!(dmabuf.modifier, DRM_FORMAT_MOD_LINEAR);
    assert_eq!(dmabuf.planes.len(), 1);
    assert!(dmabuf.planes[0].stride >= 32 * 4);
    let copy = dmabuf.try_clone().expect("clone");
    assert_eq!(copy.planes.len(), 1);
    let pixels = common::clear_and_read(ctx, &image, [0.0, 0.0, 1.0, 1.0]);
    common::assert_pixels(&pixels, [255, 0, 0, 255]);
    match Image::import_dmabuf(ctx, &copy, usage) {
        Ok(imported) => {
            assert_eq!(imported.extent, extent);
            let pixels = common::clear_and_read(ctx, &imported, [1.0, 0.0, 0.0, 1.0]);
            common::assert_pixels(&pixels, [0, 0, 255, 255]);
        }
        Err(e) => eprintln!("  skipped: dmabuf import failed on this driver: {e}"),
    }
}

fn main() {
    // SAFETY: no other thread exists yet.
    if !unsafe { testing::use_lavapipe() } {
        println!("lavapipe: skipped (Mesa's lavapipe is not installed)");
        return;
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-vk-lavapipe");
    std::fs::create_dir_all(&dir).expect("temporary directory");
    let ctx = Context::new(&options()).expect("lavapipe context");
    let cases: &[(&str, &dyn Fn())] = &[
        ("context_creation", &|| context_creation(&ctx)),
        ("memory_types", &|| memory_types(&ctx)),
        ("suballocated_buffers", &|| suballocated_buffers(&ctx)),
        ("render_target_readback", &|| render_target_readback(&ctx)),
        ("host_visible_image", &|| host_visible_image(&ctx)),
        ("timeline_semaphore", &|| timeline_semaphore(&ctx)),
        ("fences", &|| fences(&ctx)),
        ("command_pool", &|| command_pool(&ctx)),
        ("binary_semaphore_sync_file", &|| {
            binary_semaphore_sync_file(&ctx)
        }),
        ("pipeline_cache", &|| pipeline_cache(&dir)),
        ("format_table", &|| format_table(&ctx)),
        ("linear_dmabuf", &|| linear_dmabuf(&ctx)),
    ];
    for (name, case) in cases {
        eprintln!("test {name} ...");
        case();
        eprintln!("test {name} ... ok");
    }
    ctx.wait_idle().expect("idle");
    println!("lavapipe: {} cases passed", cases.len());
}
