// HyperTK integration test, no upstream counterpart.
//
// A LayerWindow end to end against a real compositor: App (Vulkan,
// presentation, seat), a bottom-anchored layer surface, a configure, frames
// drawn from scene damage and an animation that keeps requesting frames.
// It needs the rig's nested compositor, so it is ignored by default.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use hypertk::core::Timer;
use hypertk::core::geom::{Color, CornerRadii, Rect, Size};
use hypertk::scene::{Fill, NodeKind, RectNode};
use hypertk::{Anchors, App, AppOptions, Layer, LayerWindow, LayerWindowOptions};

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn layer_window_configures_and_draws() {
    hypertk::core::log::init_for_tests();
    let app = App::new(AppOptions {
        app_id: "hypertk-test".into(),
        ..AppOptions::default()
    })
    .expect("app");
    let window = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: Layer::Top,
            anchors: Anchors::BOTTOM | Anchors::LEFT | Anchors::RIGHT,
            size: Size::new(0.0, 48.0),
            exclusive_zone: 48,
            namespace: "hypertk-test".into(),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window");

    let configured = Rc::new(Cell::new(Size::ZERO));
    let frames = Rc::new(Cell::new(0u32));
    {
        let configured = configured.clone();
        window.on_configure(move |window, size| {
            configured.set(size);
            let root = window.scene().root();
            window.scene().append(
                root,
                NodeKind::Rect(RectNode {
                    rect: Rect::new(8.0, 8.0, 64.0, 32.0),
                    fill: Fill::Solid(Color::new(0.2, 0.4, 0.8, 1.0)),
                    radii: CornerRadii::uniform(8.0),
                    border: None,
                    antialiasing: true,
                }),
            );
        });
    }
    {
        let frames = frames.clone();
        let app = app.clone();
        window
            .on_frame(move |window, _time| {
                frames.set(frames.get() + 1);
                if frames.get() < 5 {
                    window.request_frame();
                } else {
                    app.quit(0);
                }
            })
            .detach();
    }
    let quit = {
        let app = app.clone();
        Timer::new(&app.event_loop(), move || app.quit(2)).expect("timer")
    };
    quit.start(Duration::from_secs(10));
    let code = app.run().expect("run");
    assert_eq!(
        code,
        0,
        "five frames before the timeout ({} drawn)",
        frames.get()
    );
    assert!(configured.get().width > 0.0);
    assert_eq!(configured.get().height, 48.0);
    window.close();
}
