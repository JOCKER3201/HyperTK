// HyperTK, no upstream counterpart: test helpers for clearing images with
// dynamic rendering and reading them back.

#![allow(dead_code)]

use hypertk_vk::{Buffer, Context, Image, command, vk};

/// A full-image colour range.
pub fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

/// Records a layout transition (synchronization2).
pub fn transition(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
) {
    let barrier = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(color_range())];
    let dep = vk::DependencyInfo::default().image_memory_barriers(&barrier);
    // SAFETY: recording into a command buffer in the recording state.
    unsafe { ctx.device().cmd_pipeline_barrier2(cmd, &dep) };
}

/// Records a clear of `image` (in `UNDEFINED`) to `color` with dynamic
/// rendering, leaving it in `final_layout`.
pub fn record_clear(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    image: &Image,
    color: [f32; 4],
    final_layout: vk::ImageLayout,
) {
    transition(
        ctx,
        cmd,
        image.raw,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    let attachment = [vk::RenderingAttachmentInfo::default()
        .image_view(image.view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue { float32: color },
        })];
    let info = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: image.extent,
        })
        .layer_count(1)
        .color_attachments(&attachment);
    // SAFETY: dynamic rendering is enabled; the image is a colour attachment.
    unsafe {
        ctx.device().cmd_begin_rendering(cmd, &info);
        ctx.device().cmd_end_rendering(cmd);
    }
    transition(
        ctx,
        cmd,
        image.raw,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        final_layout,
    );
}

/// Records a copy of a 4-byte-per-pixel image (in `TRANSFER_SRC_OPTIMAL`)
/// into a tightly packed buffer.
pub fn record_readback(ctx: &Context, cmd: vk::CommandBuffer, image: &Image, buffer: &Buffer) {
    let region = [vk::BufferImageCopy {
        buffer_offset: 0,
        buffer_row_length: 0,
        buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        },
        image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
        image_extent: vk::Extent3D {
            width: image.extent.width,
            height: image.extent.height,
            depth: 1,
        },
    }];
    // SAFETY: the image is in TRANSFER_SRC_OPTIMAL and the buffer is large
    // enough for the region.
    unsafe {
        ctx.device().cmd_copy_image_to_buffer(
            cmd,
            image.raw,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buffer.raw,
            &region,
        );
    }
}

/// Clears `image` to `color` and returns its pixels (4 bytes each).
pub fn clear_and_read(ctx: &Context, image: &Image, color: [f32; 4]) -> Vec<u8> {
    let size = u64::from(image.extent.width) * u64::from(image.extent.height) * 4;
    let buffer = Buffer::new(ctx, size, vk::BufferUsageFlags::TRANSFER_DST, true).expect("buffer");
    command::one_shot(ctx, |cmd| {
        record_clear(
            ctx,
            cmd,
            image,
            color,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        );
        let barrier = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .buffer(buffer.raw)
            .size(vk::WHOLE_SIZE)];
        record_readback(ctx, cmd, image, &buffer);
        let dep = vk::DependencyInfo::default().buffer_memory_barriers(&barrier);
        // SAFETY: recording state.
        unsafe { ctx.device().cmd_pipeline_barrier2(cmd, &dep) };
    })
    .expect("one-shot submission");
    let mut out = vec![0u8; size as usize];
    buffer.read(0, &mut out);
    out
}

/// Asserts that every pixel is within 1 of `expected` per channel.
pub fn assert_pixels(pixels: &[u8], expected: [u8; 4]) {
    for (i, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
        for c in 0..4 {
            let d = (i16::from(px[c]) - i16::from(expected[c])).abs();
            assert!(d <= 1, "pixel {i}: {px:?}, expected {expected:?}");
        }
    }
}
