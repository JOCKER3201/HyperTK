//! HyperTK, no upstream counterpart: `CaptureView` (QML's `ScreencopyView`
//! as Quickshell documents it) in a headless window (`hypertk::testing`,
//! feature `testing`): the demand it holds on its source while shown, its
//! sizes from a frame (upright through the buffer transform, implicit size
//! ÷ scale and fitted into `constraint_size`), and no nodes without a
//! renderer. No Wayland, no GPU, no session. Expected values: the contract
//! (`docs/api/hypertk-svc-wayland.md` section 6) and the transform's
//! definition (a 90° rotation swaps width and height).
#![cfg(feature = "testing")]

use std::time::Duration;

use hypertk::CaptureView;
use hypertk::prelude::*;
use hypertk::scene::{BufferTransform, LiveFrame, LiveTexture, NodeKind, TextureId};
use hypertk::testing::HeadlessWindow;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

/// The image nodes in the window's scene.
fn image_nodes(window: &HeadlessWindow) -> usize {
    let scene = window.window().scene();
    let mut count = 0;
    let mut stack = vec![scene.root()];
    while let Some(id) = stack.pop() {
        if matches!(scene.kind(id), NodeKind::Image(_)) {
            count += 1;
        }
        stack.extend_from_slice(scene.children(id));
    }
    count
}

#[test]
fn demand_follows_visibility_and_source() {
    let window = HeadlessWindow::new(Size::new(200.0, 100.0));
    let view = CaptureView::new();
    let texture = LiveTexture::new();
    view.source.set(Some(texture.clone()));
    window.frame(ms(16));
    assert_eq!(texture.demand_count(), 0, "not in a window yet");
    window.content_item().add_child(&view);
    window.frame(ms(32));
    assert_eq!(texture.demand_count(), 1, "shown in a window");

    view.visible.set(false);
    window.frame(ms(48));
    assert_eq!(texture.demand_count(), 0, "hidden");
    view.visible.set(true);
    window.frame(ms(64));
    assert_eq!(texture.demand_count(), 1);

    // A hidden parent hides it too.
    window.content_item().visible.set(false);
    window.frame(ms(80));
    assert_eq!(texture.demand_count(), 0, "an ancestor is hidden");
    window.content_item().visible.set(true);
    window.frame(ms(96));
    assert_eq!(texture.demand_count(), 1);

    // Another source moves the demand; no source drops it.
    let other = LiveTexture::new();
    view.source.set(Some(other.clone()));
    window.frame(ms(112));
    assert_eq!((texture.demand_count(), other.demand_count()), (0, 1));
    view.source.set(None);
    window.frame(ms(128));
    assert_eq!(other.demand_count(), 0, "the source was cleared");

    // Removed from its window.
    view.source.set(Some(texture.clone()));
    window.frame(ms(144));
    assert_eq!(texture.demand_count(), 1);
    view.set_parent(None);
    window.frame(ms(160));
    assert_eq!(texture.demand_count(), 0, "removed from the window");
}

#[test]
fn sizes_come_from_the_upright_frame() {
    let window = HeadlessWindow::new(Size::new(200.0, 100.0));
    let view = CaptureView::new();
    window.content_item().add_child(&view);
    let texture = LiveTexture::new();
    view.source.set(Some(texture.clone()));
    window.frame(ms(16));
    assert!(!view.has_content.get());
    assert_eq!(view.source_size.get(), Size::new(0.0, 0.0));
    assert_eq!(
        (view.implicit_width.get(), view.implicit_height.get()),
        (0.0, 0.0)
    );

    // An 8×6 buffer rotated by 90°: 6×8 upright.
    texture.set_frame(Some(LiveFrame {
        texture: TextureId(42),
        size: (8, 6),
        transform: BufferTransform::Rotate90,
        serial: 1,
    }));
    window.frame(ms(32));
    assert!(view.has_content.get());
    assert_eq!(view.source_size.get(), Size::new(6.0, 8.0));
    // Scale 1: the implicit size is the upright size.
    assert_eq!(window.window().scale(), 1.0);
    assert_eq!(
        (view.implicit_width.get(), view.implicit_height.get()),
        (6.0, 8.0)
    );

    // Fitted into the constraint, aspect kept.
    view.constraint_size.set(Some(Size::new(3.0, 3.0)));
    window.frame(ms(48));
    assert_eq!(
        (view.implicit_width.get(), view.implicit_height.get()),
        (2.25, 3.0)
    );
    view.constraint_size.set(None);
    window.frame(ms(64));
    assert_eq!(
        (view.implicit_width.get(), view.implicit_height.get()),
        (6.0, 8.0)
    );

    // Without a renderer no nodes are made.
    view.width.set(60.0);
    view.height.set(80.0);
    window.frame(ms(80));
    assert_eq!(image_nodes(&window), 0);

    // The frame goes: no content.
    texture.set_frame(None);
    window.frame(ms(96));
    assert!(!view.has_content.get());
    assert_eq!(view.source_size.get(), Size::new(0.0, 0.0));
    assert_eq!(
        (view.implicit_width.get(), view.implicit_height.get()),
        (0.0, 0.0)
    );
}
