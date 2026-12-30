//! HyperTK, no upstream counterpart: the client and the embedded backend render the same scenes
//! pixel for pixel (docs/EMBEDDED.md section 4.6; unit embed-draw).
//!
//! Every scene is built once, in an embedded app on hypertk-fake-host with its device (lavapipe
//! unless `HYPERTK_TEST_REAL_GPU=1`). The embedded side is what the fake host composes from the
//! `ShellImage`s the backend hands over (`FakeHost::pixels`). The client side is the client
//! backend's draw of the same windows: each window's scene rendered offscreen at the window's scale
//! into the client backend's buffer size (`Scale::apply`, which every embedded image must match)
//! with the window's colour as the clear colour
//! (`Renderer::render_to_pixels`, what `Window::draw` records into a presented buffer), placed
//! where the compositor shows the window. The two must agree exactly, at scale 1 and 1.5, for
//! rectangles, text, an image, a blur and a popup, and again after a partial redraw (an image
//! reused from the pool repaints what it missed).
//!
//! Further cases: an HDR external image (R16G16B16A16_SFLOAT, PQ/BT.2020, timeline sync) reaches
//! the host unchanged and its release callback runs; the images of the pool are reused only after
//! their release, and a pool whose images are all still read repaints correctly once they come
//! back; a hidden window keeps no images; a hidden (kiosk) output gets nothing; a degraded host
//! gets no images and one log line, and `set_external_image` refuses without a device or without
//! the embedded backend; device memory stays the same over 100 frames and comes back when the
//! shell goes.
//!
//! The cases run in `main` after the driver is selected (`harness = false`).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hypertk::core::geom::{Color, Rect, Size};
use hypertk::embedded::contract::color::ColorDescription;
use hypertk::embedded::contract::effects::{EffectDecision, WindowEffect};
use hypertk::embedded::contract::render::{FrameContext, ImageSync, RenderOutcome, ShellImage};
use hypertk::embedded::contract::scene::Element;
use hypertk::embedded::contract::{
    Event, Host, ImageId, InputDisposition, InputEvent, OutputId, Registration, Shell,
    ShellFactory, Snapshot,
};
use hypertk::embedded::{
    EmbeddedOptions, ExternalImage, LoopDriver, LoopGuard, set_external_image, shell_factory,
};
use hypertk::image::ImageSource;
use hypertk::present::Scale;
use hypertk::window::Window;
use hypertk::{
    Anchors, App, AppOptions, Blur, Error, Image, ImageStatus, Layer, LayerWindow,
    LayerWindowOptions, PopupEdge, PopupOptions, PopupWindow, Rectangle, Text,
};
use hypertk_fake_host::blend::{self, PixelBox};
use hypertk_fake_host::hyperwm_vulkan::testing::run_cases;
use hypertk_fake_host::hyperwm_vulkan::{TimelineSemaphore, vk};
use hypertk_fake_host::{FakeHost, FakeHostOptions, FrameError, OutputSpec, Picture, testing};

const FIRST: OutputId = OutputId(1);

// ------------------------------------------------------------------ //
// Log capture (one thread: the cases run one after another in main)

static LOGS: Mutex<Vec<(log::Level, String)>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata())
            && let Ok(mut logs) = LOGS.lock()
        {
            logs.push((record.level(), record.args().to_string()));
        }
    }

    fn flush(&self) {}
}

fn clear_log() {
    if let Ok(mut logs) = LOGS.lock() {
        logs.clear();
    }
}

/// The info lines since the last [`clear_log`] that contain `text`.
fn info_lines(text: &str) -> usize {
    LOGS.lock().map_or(0, |logs| {
        logs.iter()
            .filter(|(level, line)| *level == log::Level::Info && line.contains(text))
            .count()
    })
}

// ------------------------------------------------------------------ //
// What the shell hands the host

/// The images of the render outcomes and the releases, in order.
#[derive(Default)]
struct Record {
    images: Vec<ShellImage>,
    events: Vec<Handed>,
    /// While set, `ImageReleased` events are held back (a compositor slow to release); they reach
    /// the shell with the first event after it is cleared.
    withhold: bool,
    withheld: Vec<ImageId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handed {
    Image(ImageId, vk::Image),
    Released(ImageId),
}

/// A shell object that records what its inner shell hands the host.
struct Recording {
    inner: Box<dyn Shell>,
    record: Rc<RefCell<Record>>,
}

impl Shell for Recording {
    fn registration(&self) -> Registration {
        self.inner.registration()
    }

    fn registered(&mut self, host: Rc<dyn Host>, snapshot: Snapshot) {
        self.inner.registered(host, snapshot);
    }

    fn event(&mut self, event: &Event) {
        let withheld = {
            let mut record = self.record.borrow_mut();
            if record.withhold {
                if let Event::ImageReleased(id) = event {
                    record.withheld.push(*id);
                    return;
                }
                Vec::new()
            } else {
                std::mem::take(&mut record.withheld)
            }
        };
        for id in withheld {
            self.record.borrow_mut().events.push(Handed::Released(id));
            self.inner.event(&Event::ImageReleased(id));
        }
        if let Event::ImageReleased(id) = event {
            self.record.borrow_mut().events.push(Handed::Released(*id));
        }
        self.inner.event(event);
    }

    fn input(&mut self, event: &InputEvent) -> InputDisposition {
        self.inner.input(event)
    }

    fn render(&mut self, frame: &FrameContext) -> RenderOutcome {
        let outcome = self.inner.render(frame);
        let mut record = self.record.borrow_mut();
        for image in &outcome.images {
            record.images.push(image.clone());
            record.events.push(Handed::Image(image.id, image.image));
        }
        outcome
    }

    fn window_effect(&mut self, effect: &WindowEffect) -> EffectDecision {
        self.inner.window_effect(effect)
    }

    fn unregistering(&mut self) {
        self.inner.unregistering();
    }
}

fn recording(factory: ShellFactory, record: Rc<RefCell<Record>>) -> ShellFactory {
    Rc::new(move || {
        Box::new(Recording {
            inner: factory(),
            record: record.clone(),
        }) as Box<dyn Shell>
    })
}

// ------------------------------------------------------------------ //
// Sessions

/// The degraded host's loop for the backend: the fake host's own `when_readable` and `at`, run by
/// `FakeHost::run_loop` (weak, so the shell does not keep its host alive).
struct FakeDriver(Weak<FakeHost>);

impl LoopDriver for FakeDriver {
    fn when_readable(&self, fd: std::os::fd::BorrowedFd<'_>, wake: Box<dyn FnOnce()>) -> LoopGuard {
        match self.0.upgrade() {
            Some(host) => host.when_readable(fd, wake),
            None => Box::new(()),
        }
    }

    fn at(&self, deadline: Instant, wake: Box<dyn FnOnce()>) -> LoopGuard {
        match self.0.upgrade() {
            Some(host) => host.at(deadline, wake),
            None => Box::new(()),
        }
    }
}

fn options() -> EmbeddedOptions {
    let app = AppOptions {
        app_id: "embedded-parity".into(),
        disable_accessibility: true,
        ..AppOptions::default()
    };
    EmbeddedOptions::new("embedded-parity", app)
}

/// The windows a scene made: the handles it keeps alive and the windows in creation order.
#[derive(Default)]
struct Made {
    keep: Vec<Box<dyn Any>>,
    windows: Vec<Window>,
    layers: Vec<LayerWindow>,
}

type Build = dyn Fn(&App, &mut Made) -> Result<(), Error>;

/// A shell started on a fake host, with what the test reads of it.
struct Session {
    host: Rc<FakeHost>,
    app: Rc<RefCell<Option<App>>>,
    made: Rc<RefCell<Made>>,
    record: Rc<RefCell<Record>>,
}

impl Session {
    fn start(host: Rc<FakeHost>, options: EmbeddedOptions, build: Rc<Build>) -> Session {
        let app: Rc<RefCell<Option<App>>> = Rc::default();
        let made: Rc<RefCell<Made>> = Rc::default();
        let record: Rc<RefCell<Record>> = Rc::default();
        let (keep_app, keep_made) = (app.clone(), made.clone());
        let factory = shell_factory(
            options,
            Rc::new(
                move |app: &App, _context: &hypertk::embedded::EmbeddedContext| {
                    let mut made = Made::default();
                    build(app, &mut made)?;
                    *keep_app.borrow_mut() = Some(app.clone());
                    {
                        let mut keep = keep_made.borrow_mut();
                        keep.windows = made.windows.clone();
                        keep.layers = made.layers.clone();
                    }
                    // The handles live as long as the shell object.
                    Ok(Box::new(made.keep) as Box<dyn Any>)
                },
            ),
        );
        host.start_shell(recording(factory, record.clone()));
        Session {
            host,
            app,
            made,
            record,
        }
    }

    fn app(&self) -> App {
        self.app.borrow().clone().expect("the app started")
    }

    fn windows(&self) -> Vec<Window> {
        self.made.borrow().windows.clone()
    }

    /// The first layer window the scene made.
    fn layer(&self) -> LayerWindow {
        self.made.borrow().layers[0].clone()
    }

    /// Runs the loop and the pending frames until `done` holds and no frame is pending (five
    /// seconds at most).
    fn settle(&self, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        // A change the test made outside a shell call asks for its frame at the end of the next one
        // (an event).
        self.host.push_event(Event::Submap(String::new()));
        loop {
            self.host.run_loop(Duration::from_millis(2));
            self.host.run_pending_frames().expect("frames");
            if done() && !self.host.frame_pending(FIRST) {
                return;
            }
            assert!(
                Instant::now() < until,
                "the scene settled within five seconds"
            );
        }
    }

    /// Stops the shell after dropping every handle the test holds.
    fn stop(self) {
        let Session {
            host,
            app,
            made,
            record,
        } = self;
        app.borrow_mut().take();
        {
            let mut made = made.borrow_mut();
            made.windows.clear();
            made.layers.clear();
        }
        drop((app, made, record));
        host.stop_shell();
    }
}

fn full_host(width: u32, height: u32, scale: f64) -> Rc<FakeHost> {
    Rc::new(FakeHost::new(FakeHostOptions::with_outputs(vec![
        OutputSpec::new("HEADLESS-1", width, height).with_scale(scale),
    ])))
}

fn layer_options(layer: Layer, anchors: Anchors, size: Size) -> LayerWindowOptions {
    LayerWindowOptions {
        layer,
        anchors,
        size,
        namespace: "parity".into(),
        ..LayerWindowOptions::default()
    }
}

/// A top-left panel of `size` in `color`.
fn panel(app: &App, made: &mut Made, size: Size, color: Color) -> Result<LayerWindow, Error> {
    let window = LayerWindow::new(
        app,
        layer_options(Layer::Top, Anchors::TOP | Anchors::LEFT, size),
    )?;
    window.color().set(color);
    made.windows.push((*window).clone());
    made.layers.push(window.clone());
    made.keep.push(Box::new(window.clone()));
    Ok(window)
}

fn rectangle(parent: &hypertk::Item, rect: Rect, color: Color, radius: f32) -> Rectangle {
    let rectangle = Rectangle::new();
    rectangle.color.set(color);
    rectangle.radius.set(radius);
    let item = &rectangle.item;
    item.x.set(rect.x);
    item.y.set(rect.y);
    item.width.set(rect.width);
    item.height.set(rect.height);
    parent.add_child(item.clone());
    rectangle
}

// ------------------------------------------------------------------ //
// The comparison

/// The client backend's draw of the session's windows, composed where the host shows them over the
/// host's background.
fn client_pixels(session: &Session) -> Picture {
    let host = &session.host;
    let info = Host::output(&**host, FIRST).expect("the output");
    let mode = info.mode.expect("a mode");
    let (width, height) = (mode.width as u32, mode.height as u32);
    let scale = info.scale;
    let app = session.app();
    let renderer = app.try_renderer().expect("the shared renderer");
    let fonts = app.fonts();
    let elements: Vec<Element> = host.scene(FIRST);
    let windows = session.windows();
    assert_eq!(
        elements.len(),
        windows.len(),
        "one element per window: {elements:#?}"
    );
    let mut order: Vec<(usize, &Element)> = elements.iter().enumerate().collect();
    order.sort_by_key(|(i, e)| (e.layer, e.z, *i));
    let mut target = host.options().background.repeat((width * height) as usize);
    for (index, element) in order {
        let window = &windows[index];
        let size = window.size();
        let (pw, ph) = client_buffer_size(size, scale);
        // The embedded image the element shows has the client buffer's size (pool sizing equals
        // the client backend's, half-pixel sides at scale 1.5 included).
        if let Some(id) = element.image {
            let record = session.record.borrow();
            let image = record
                .images
                .iter()
                .rev()
                .find(|i| i.id == id)
                .expect("the element's image was handed over");
            assert_eq!(
                (image.width, image.height),
                (pw, ph),
                "the embedded image of a {size:?} window at scale {scale} has the client \
                 buffer's size"
            );
        }
        let clear = window.color().get();
        let rgba = renderer
            .borrow_mut()
            .render_to_pixels(
                &window.scene(),
                pw,
                ph,
                scale as f32,
                clear,
                &fonts.borrow(),
            )
            .expect("the client draw");
        let picture = Picture {
            width: pw,
            height: ph,
            rgba,
        };
        let src = blend::source_rect(&picture, None).expect("a picture");
        let r = element.rect;
        let draw = blend::Draw {
            picture: &picture,
            dst: PixelBox::from_logical(r.x, r.y, r.width, r.height, scale),
            src,
            clip: None,
            opacity: blend::opacity8(element.opacity),
        };
        blend::draw_over(&mut target, width, height, &draw);
    }
    Picture {
        width,
        height,
        rgba: target,
    }
}

/// The buffer size the client backend gives a window of logical `size` at `scale`: the logical
/// size rounded to whole pixels by the configure, then `Surface::buffer_size` (`Scale::apply` with
/// the scale in 120ths of wp_fractional_scale).
fn client_buffer_size(size: Size, scale: f64) -> (u32, u32) {
    let scale = Scale((scale * 120.0).round() as u32);
    (
        scale.apply(size.width.max(0.0).round() as u32),
        scale.apply(size.height.max(0.0).round() as u32),
    )
}

/// Asserts that the embedded composition equals the client draw, naming the first differing pixel;
/// returns the number of distinct pixel values (the scene drew what it was meant to: one value per
/// colour, more for edges, glyphs and blurs).
fn assert_parity(case: &str, session: &Session) -> usize {
    let embedded = session.host.pixels(FIRST).expect("a composed frame");
    let client = client_pixels(session);
    assert_eq!(
        (embedded.width, embedded.height),
        (client.width, client.height)
    );
    let mut first = None;
    let mut differing = 0;
    for y in 0..client.height {
        for x in 0..client.width {
            let (e, c) = (embedded.pixel(x, y), client.pixel(x, y));
            if e != c {
                differing += 1;
                first.get_or_insert((x, y, e, c));
            }
        }
    }
    if let Some((x, y, e, c)) = first {
        panic!(
            "{case}: {differing} pixels differ; the first at ({x}, {y}): \
             embedded {e:?}, client {c:?}"
        );
    }
    let mut values: Vec<[u8; 4]> = (0..client.height)
        .flat_map(|y| (0..client.width).map(move |x| (x, y)))
        .map(|(x, y)| client.pixel(x, y))
        .collect();
    values.sort_unstable();
    values.dedup();
    values.len()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

// ------------------------------------------------------------------ //
// Scenes

const SCALES: [f64; 2] = [1.0, 1.5];

/// Runs `build` at both scales on a 320 × 240 pixel output and compares; each of `changes` alters
/// the scene afterwards and the comparison runs again on its partial redraw. With two changes or
/// more, the last redraw must reuse an image of the pool, which then repaints what it missed. The
/// picture must hold at least `min_values` distinct pixel values (the background included).
fn parity(
    name: &str,
    build: Rc<Build>,
    ready: fn(&Session) -> bool,
    changes: &[fn(&Session)],
    min_values: usize,
) {
    if !testing::device_or_skip() {
        return;
    }
    for scale in SCALES {
        let session = Session::start(full_host(320, 240, scale), options(), build.clone());
        session.settle(|| ready(&session));
        let values = assert_parity(&format!("{name} at scale {scale}"), &session);
        assert!(
            values >= min_values,
            "{name} at scale {scale}: {values} distinct pixel values, \
             at least {min_values} expected"
        );
        for (step, change) in changes.iter().enumerate() {
            let before = session.record.borrow().images.len();
            change(&session);
            session.settle(|| true);
            let images = session.record.borrow().images.clone();
            assert!(
                images.len() > before,
                "{name} at scale {scale}: change {step} drew a new image"
            );
            let last = images.last().expect("an image");
            assert!(
                last.damage.as_ref().is_some_and(|d| !d.is_empty()),
                "{name} at scale {scale}: a partial redraw names its damage: {:?}",
                last.damage
            );
            if step > 0 {
                // The image of the previous draw is still shown; an earlier one was released and
                // is drawn into again, repainting the damage of the draws it missed.
                let previous = &images[images.len() - 2];
                assert_ne!(
                    last.image, previous.image,
                    "the shown image is not drawn into"
                );
                assert!(
                    images[..images.len() - 2]
                        .iter()
                        .any(|i| i.image == last.image),
                    "{name} at scale {scale}: change {step} reused a pool image"
                );
            }
            assert_parity(
                &format!("{name} at scale {scale}, redrawn after change {step}"),
                &session,
            );
        }
        println!("    {name} at scale {scale}: identical ({values} distinct pixel values)");
        // The items the scenes kept for the test go before their app.
        CHANGED.with(|c| c.borrow_mut().clear());
        IMAGE.with(|slot| slot.borrow_mut().clear());
        session.stop();
    }
}

fn always(_: &Session) -> bool {
    true
}

thread_local! {
    /// The rectangles the partial redraws of `rectangles` change, one per change.
    static CHANGED: RefCell<Vec<Rectangle>> = const { RefCell::new(Vec::new()) };
}

fn rectangles() {
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(200.0, 120.0),
            Color::new(0.1, 0.12, 0.2, 0.9),
        )?;
        let content = window.content_item();
        let first = rectangle(
            &content,
            Rect::new(8.0, 8.0, 60.0, 40.0),
            Color::new(0.9, 0.2, 0.1, 1.0),
            0.0,
        );
        rectangle(
            &content,
            Rect::new(40.0, 30.0, 70.0, 50.0),
            Color::new(0.1, 0.7, 0.3, 0.6),
            12.0,
        );
        let changed = rectangle(
            &content,
            Rect::new(130.0, 60.0, 50.0, 40.0),
            Color::new(1.0, 1.0, 0.0, 1.0),
            6.5,
        );
        // Apart, so that the second redraw repaints the first change only because its image
        // missed it.
        CHANGED.with(|c| *c.borrow_mut() = vec![changed, first]);
        Ok(())
    });
    parity(
        "rectangles",
        build,
        always,
        &[
            |_| recolour_changed(0, Color::new(0.2, 0.4, 1.0, 0.8)),
            |_| recolour_changed(1, Color::new(0.6, 0.1, 0.8, 1.0)),
        ],
        5,
    );
}

/// Recolours the `index`th rectangle of [`CHANGED`].
fn recolour_changed(index: usize, color: Color) {
    CHANGED.with(|c| {
        if let Some(rect) = c.borrow().get(index) {
            rect.color.set(color);
        }
    });
}

fn text() {
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(220.0, 60.0),
            Color::new(1.0, 1.0, 1.0, 1.0),
        )?;
        let text = Text::new();
        text.text.set("Parity Ag 1.5 x 0123".into());
        text.color.set(Color::new(0.1, 0.1, 0.15, 1.0));
        text.font_size.set(17.0);
        text.item.x.set(6.0);
        text.item.y.set(10.0);
        text.item.width.set(210.0);
        text.item.height.set(40.0);
        window.content_item().add_child(text.item.clone());
        Ok(())
    });
    parity("text", build, always, &[], 8);
}

thread_local! {
    /// The images of the `image` scene, until they loaded.
    static IMAGE: RefCell<Vec<Image>> = const { RefCell::new(Vec::new()) };
}

fn image() {
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(120.0, 100.0),
            Color::new(0.0, 0.0, 0.0, 0.0),
        )?;
        let image = Image::with_source(ImageSource::Path(fixture("tk_items_2x3.png")));
        image.smooth.set(false);
        image.item.x.set(10.0);
        image.item.y.set(6.0);
        image.item.width.set(40.0);
        image.item.height.set(60.0);
        window.content_item().add_child(image.item.clone());
        let smooth = Image::with_source(ImageSource::Path(fixture("tk_items_2x3.png")));
        smooth.item.x.set(60.0);
        smooth.item.y.set(10.0);
        smooth.item.width.set(50.0);
        smooth.item.height.set(75.0);
        window.content_item().add_child(smooth.item.clone());
        IMAGE.with(|slot| *slot.borrow_mut() = vec![image, smooth]);
        Ok(())
    });
    parity(
        "image",
        build,
        |_| {
            IMAGE.with(|slot| {
                slot.borrow()
                    .iter()
                    .all(|i| i.status.get() == ImageStatus::Ready)
            })
        },
        &[],
        4,
    );
}

fn blur() {
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(160.0, 100.0),
            Color::new(0.95, 0.95, 0.9, 1.0),
        )?;
        let blur = Blur::new();
        blur.radius.set(6.0);
        blur.item.x.set(10.0);
        blur.item.y.set(10.0);
        blur.item.width.set(140.0);
        blur.item.height.set(80.0);
        rectangle(
            &blur.item,
            Rect::new(10.0, 10.0, 50.0, 50.0),
            Color::new(0.8, 0.1, 0.4, 1.0),
            0.0,
        );
        rectangle(
            &blur.item,
            Rect::new(70.0, 20.0, 40.0, 40.0),
            Color::new(0.1, 0.3, 0.9, 1.0),
            20.0,
        );
        window.content_item().add_child(blur.item.clone());
        Ok(())
    });
    parity("blur", build, always, &[], 16);
}

fn popup() {
    let build: Rc<Build> = Rc::new(|app, made| {
        let bar = panel(
            app,
            made,
            Size::new(200.0, 40.0),
            Color::new(0.2, 0.2, 0.25, 1.0),
        )?;
        rectangle(
            &bar.content_item(),
            Rect::new(10.0, 4.0, 50.0, 32.0),
            Color::new(0.4, 0.6, 0.9, 1.0),
            8.0,
        );
        let options = PopupOptions {
            anchor_rect: Rect::new(10.0, 0.0, 50.0, 40.0),
            anchor: PopupEdge::BottomLeft,
            gravity: PopupEdge::BottomRight,
            size: Size::new(100.0, 60.0),
            ..PopupOptions::default()
        };
        let popup = PopupWindow::new(&bar, options)?;
        popup.color().set(Color::new(0.98, 0.98, 0.98, 0.95));
        rectangle(
            &popup.content_item(),
            Rect::new(6.0, 6.0, 88.0, 20.0),
            Color::new(0.9, 0.5, 0.1, 1.0),
            4.0,
        );
        let label = Text::new();
        label.text.set("Popup".into());
        label.color.set(Color::new(0.0, 0.0, 0.0, 1.0));
        label.font_size.set(13.0);
        label.item.x.set(8.0);
        label.item.y.set(32.0);
        label.item.width.set(84.0);
        label.item.height.set(22.0);
        popup.content_item().add_child(label.item.clone());
        made.windows.push((*popup).clone());
        made.keep.push(Box::new(popup));
        Ok(())
    });
    parity("popup", build, always, &[], 8);
}

// ------------------------------------------------------------------ //
// External images

/// `value` as an IEEE 754 half float (normal values and zero only, enough for test pixels).
fn half(value: f32) -> u16 {
    if value == 0.0 {
        return 0;
    }
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = ((bits >> 13) & 0x3ff) as u16;
    sign | ((exponent as u16) << 10) | mantissa
}

fn hdr_external_image_passes_through() {
    if !testing::device_or_skip() {
        return;
    }
    let (width, height) = (16u32, 8u32);
    let host = full_host(width, height, 1.0);
    let context = host.vulkan_context().expect("the fake host's device");
    let pixel: Vec<u8> = [0.5f32, 0.25, 1.0, 1.0]
        .iter()
        .flat_map(|&v| half(v).to_le_bytes())
        .collect();
    let hdr = host
        .create_test_image(
            vk::Format::R16G16B16A16_SFLOAT,
            width,
            height,
            &pixel.repeat((width * height) as usize),
        )
        .expect("an HDR image");
    let semaphore = TimelineSemaphore::new(&context, 0).expect("a timeline semaphore");

    let build: Rc<Build> = Rc::new(|app, made| {
        let window = LayerWindow::new(
            app,
            layer_options(Layer::Background, Anchors::ALL, Size::ZERO),
        )?;
        made.windows.push((*window).clone());
        made.layers.push(window.clone());
        made.keep.push(Box::new(window));
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    let window = session.layer();

    let mut shell_image = hdr.shell_image(ImageId(0));
    shell_image.color = ColorDescription::bt2020_pq();
    shell_image.sync = ImageSync::Timeline {
        semaphore: semaphore.raw,
        value: 1,
    };
    shell_image.premultiplied = true;
    let released = Rc::new(Cell::new(0));
    let mut external = ExternalImage::new(shell_image.clone());
    {
        let released = released.clone();
        external.on_released = Some(Box::new(move || released.set(released.get() + 1)));
    }
    set_external_image(&window, Some(external)).expect("the embedded backend has a device");
    // The work "on another queue" completes before the host reads.
    semaphore.signal(1).expect("signalled");
    let before = session.record.borrow().images.len();
    session.settle(|| true);

    let handed = session.record.borrow().images[before..].to_vec();
    assert_eq!(handed.len(), 1, "one image went out: {handed:#?}");
    let sent = &handed[0];
    assert_ne!(sent.id, ImageId(0), "the backend assigns the id");
    let mut expected = shell_image.clone();
    expected.id = sent.id;
    assert_eq!(*sent, expected, "format, colour, layout and sync unchanged");
    assert_eq!(host.scene(FIRST)[0].image, Some(sent.id));
    // The host read it after the semaphore (clamped to 8 bits for its picture).
    let picture = host.pixels(FIRST).expect("a frame");
    assert_eq!(picture.pixel(3, 3), [128, 64, 255, 255]);
    assert_eq!(released.get(), 0, "still shown");

    // Back to the scene: the external image is released and its owner told once.
    set_external_image(&window, None).expect("a device");
    session.settle(|| true);
    assert_eq!(released.get(), 1);
    assert!(
        session
            .record
            .borrow()
            .events
            .contains(&Handed::Released(sent.id))
    );
    session.settle(|| true);
    assert_eq!(released.get(), 1, "once");
    drop(window);
    session.stop();
    drop((hdr, semaphore));
}

/// A layer window redrawn for another reason while it shows an external image keeps that image:
/// nothing is handed over again and `on_released` does not run while the image is shown.
fn external_image_survives_redraw() {
    if !testing::device_or_skip() {
        return;
    }
    let (width, height) = (16u32, 8u32);
    let host = full_host(width, height, 1.0);
    let pixel: Vec<u8> = [0.5f32, 0.25, 1.0, 1.0]
        .iter()
        .flat_map(|&v| half(v).to_le_bytes())
        .collect();
    let hdr = host
        .create_test_image(
            vk::Format::R16G16B16A16_SFLOAT,
            width,
            height,
            &pixel.repeat((width * height) as usize),
        )
        .expect("an HDR image");
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = LayerWindow::new(
            app,
            layer_options(Layer::Background, Anchors::ALL, Size::ZERO),
        )?;
        made.windows.push((*window).clone());
        made.layers.push(window.clone());
        made.keep.push(Box::new(window));
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    let window = session.layer();
    let mut shell_image = hdr.shell_image(ImageId(0));
    shell_image.color = ColorDescription::bt2020_pq();
    let released = Rc::new(Cell::new(0));
    let mut external = ExternalImage::new(shell_image);
    {
        let released = released.clone();
        external.on_released = Some(Box::new(move || released.set(released.get() + 1)));
    }
    set_external_image(&window, Some(external)).expect("the embedded backend has a device");
    session.settle(|| true);
    let handed = session.record.borrow().images.len();
    let sent = session.record.borrow().images.last().expect("an image").id;

    // Something else dirties the window, twice.
    for color in [
        Color::new(0.1, 0.2, 0.3, 1.0),
        Color::new(0.3, 0.2, 0.1, 1.0),
    ] {
        window.color().set(color);
        session.settle(|| true);
    }
    assert_eq!(
        session.record.borrow().images.len(),
        handed,
        "nothing is handed over again"
    );
    assert_eq!(host.scene(FIRST)[0].image, Some(sent));
    assert_eq!(released.get(), 0, "still shown");

    set_external_image(&window, None).expect("a device");
    session.settle(|| true);
    assert_eq!(released.get(), 1);
    drop(window);
    session.stop();
    drop(hdr);
}

// ------------------------------------------------------------------ //
// The pool, kiosk outputs, the degraded host, memory

/// Checks that every image handed over again had been released under its previous id first.
fn assert_reuse_after_release(events: &[Handed]) {
    let mut held: Vec<(ImageId, vk::Image)> = Vec::new();
    for event in events {
        match *event {
            Handed::Image(id, raw) => {
                assert!(
                    !held.iter().any(|&(_, r)| r == raw),
                    "image {raw:?} handed over again as {id:?} before its release: {events:?}"
                );
                held.push((id, raw));
            }
            Handed::Released(id) => held.retain(|&(i, _)| i != id),
        }
    }
}

thread_local! {
    static ANIMATED: RefCell<Option<Rectangle>> = const { RefCell::new(None) };
}

fn memory_is_stable_and_images_are_reused_after_release() {
    if !testing::device_or_skip() {
        return;
    }
    let host = full_host(200, 120, 1.5);
    let context = host.vulkan_context().expect("the fake host's device");
    context.trim_memory();
    let idle = context.memory_stats();

    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(120.0, 70.0),
            Color::new(0.1, 0.1, 0.1, 1.0),
        )?;
        let blur = Blur::new();
        blur.radius.set(4.0);
        blur.item.width.set(120.0);
        blur.item.height.set(70.0);
        let moving = rectangle(
            &blur.item,
            Rect::new(10.0, 10.0, 30.0, 30.0),
            Color::new(0.9, 0.9, 0.2, 1.0),
            4.0,
        );
        window.content_item().add_child(blur.item.clone());
        ANIMATED.with(|slot| *slot.borrow_mut() = Some(moving));
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    let step = |frame: u32| {
        ANIMATED.with(|slot| {
            if let Some(rect) = slot.borrow().as_ref() {
                rect.item.x.set(10.0 + (frame % 40) as f32 * 2.0);
            }
        });
        session.settle(|| true);
    };
    let renderer = session.app().try_renderer().expect("the shared renderer");
    for frame in 0..40 {
        step(frame);
    }
    renderer.borrow_mut().trim();
    context.trim_memory();
    let warm = context.memory_stats();
    let images_before = session.record.borrow().images.len();
    for frame in 40..140 {
        step(frame);
    }
    renderer.borrow_mut().trim();
    context.trim_memory();
    let after = context.memory_stats();
    let images = session.record.borrow().images.len() - images_before;
    assert!(images >= 100, "every step drew an image ({images})");
    assert_eq!(warm, after, "device memory over 100 frames");

    let events = session.record.borrow().events.clone();
    assert_reuse_after_release(&events);
    let mut distinct: Vec<vk::Image> = session
        .record
        .borrow()
        .images
        .iter()
        .map(|i| i.image)
        .collect();
    distinct.sort_by_key(|raw| vk::Handle::as_raw(*raw));
    distinct.dedup();
    assert!(
        distinct.len() <= 3,
        "the pool holds at most three images ({})",
        distinct.len()
    );
    println!(
        "    {images} frames on {} pooled images; {after:?}",
        distinct.len()
    );
    drop(renderer);
    ANIMATED.with(|slot| slot.borrow_mut().take());
    session.stop();
    context.trim_memory();
    assert_eq!(
        context.memory_stats(),
        idle,
        "the shell's device memory is gone with it"
    );
}

/// The images handed over and not yet released.
fn held_images(session: &Session) -> usize {
    let record = session.record.borrow();
    let handed = record
        .events
        .iter()
        .filter(|e| matches!(e, Handed::Image(..)))
        .count();
    handed - (record.events.len() - handed)
}

/// The images handed over and not released yet, in the order they were handed.
fn outstanding_images(session: &Session) -> Vec<ImageId> {
    let mut held = Vec::new();
    for event in &session.record.borrow().events {
        match *event {
            Handed::Image(id, _) => held.push(id),
            Handed::Released(id) => held.retain(|&i| i != id),
        }
    }
    held
}

fn hidden_window_frees_its_images() {
    if !testing::device_or_skip() {
        return;
    }
    let host = full_host(320, 240, 1.5);
    let context = host.vulkan_context().expect("the fake host's device");
    // A small panel keeps the renderer warm; the large one starts hidden.
    let build: Rc<Build> = Rc::new(|app, made| {
        for (size, visible) in [
            (Size::new(60.0, 30.0), true),
            (Size::new(200.0, 140.0), false),
        ] {
            let window = panel(app, made, size, Color::new(0.2, 0.3, 0.4, 1.0))?;
            rectangle(
                &window.content_item(),
                Rect::new(4.0, 4.0, 20.0, 20.0),
                Color::new(0.9, 0.5, 0.1, 1.0),
                3.0,
            );
            window.visible().set(visible);
        }
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    let renderer = session.app().try_renderer().expect("the shared renderer");
    let trimmed = || {
        renderer.borrow_mut().trim();
        context.trim_memory();
        context.memory_stats()
    };
    let large = session.made.borrow().layers[1].clone();
    let before = trimmed();
    let bytes = |stats: hypertk_fake_host::hyperwm_vulkan::MemoryStats| {
        stats.suballocated_bytes + stats.dedicated_bytes
    };
    // One image of the large window: 200 × 140 logical pixels at scale 1.5, four bytes each.
    let image_bytes = 300 * 210 * 4;

    // The renderer's small per-frame buffers settle over the first rounds (a few hundred bytes);
    // an image left in the pool would be a quarter of a megabyte.
    let slack = 4096;
    let small_id = host.scene(FIRST)[0].id;
    for round in 0..3 {
        large.visible().set(true);
        session.settle(|| host.scene(FIRST).len() == 2 && held_images(&session) == 2);
        let shown = trimmed();
        let scene = host.scene(FIRST);
        let small_image = scene
            .iter()
            .find(|e| e.id == small_id)
            .and_then(|e| e.image)
            .expect("the small panel's image");
        let large_image = scene
            .iter()
            .find(|e| e.id != small_id)
            .and_then(|e| e.image)
            .expect("the large window's image");
        large.visible().set(false);
        session.settle(|| host.scene(FIRST).len() == 1);
        // The output repaints without the element and releases its image (the compositor
        // releases after the frame that no longer reads it); only the small panel's stays held.
        host.frame(FIRST).expect("a frame");
        session.settle(|| held_images(&session) == 1);
        // The pool's own image came back: the one the host still holds is the small panel's.
        assert_eq!(
            outstanding_images(&session),
            vec![small_image],
            "round {round}: only the small panel's image is held"
        );
        assert!(
            session
                .record
                .borrow()
                .events
                .contains(&Handed::Released(large_image)),
            "round {round}: the large window's image {large_image:?} is released"
        );
        let scene = host.scene(FIRST);
        assert_eq!(scene.len(), 1, "round {round}: one element left");
        assert_eq!(
            (scene[0].id, scene[0].image),
            (small_id, Some(small_image)),
            "round {round}: the small panel is untouched"
        );
        let now = trimmed();
        assert!(
            bytes(shown) >= bytes(now) + image_bytes,
            "round {round}: hiding freed the window's images: shown {shown:?}, hidden {now:?}"
        );
        assert!(
            bytes(now) <= bytes(before) + slack,
            "round {round}: the hidden window keeps no images: before {before:?}, hidden {now:?}"
        );
    }
    println!("    hidden: {before:?} before, {:?} after", trimmed());
    drop((renderer, large));
    session.stop();
}

/// Every image of the pool is still read: while the compositor releases nothing, the window
/// draws into at most `MAX_IMAGES` (3) images, hands nothing over again, logs no error, and
/// repaints correctly once the releases arrive.
fn pool_exhaustion_repaints_later() {
    if !testing::device_or_skip() {
        return;
    }
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(200.0, 120.0),
            Color::new(0.1, 0.12, 0.2, 0.9),
        )?;
        let content = window.content_item();
        let rects = [
            Rect::new(8.0, 8.0, 40.0, 30.0),
            Rect::new(70.0, 40.0, 40.0, 30.0),
            Rect::new(140.0, 80.0, 40.0, 30.0),
        ]
        .map(|rect| rectangle(&content, rect, Color::new(0.9, 0.2, 0.1, 1.0), 4.0));
        CHANGED.with(|c| *c.borrow_mut() = rects.to_vec());
        Ok(())
    });
    let session = Session::start(full_host(320, 240, 1.5), options(), build);
    session.settle(|| true);
    let host = session.host.clone();
    let start = session.record.borrow().images.len();
    clear_log();

    session.record.borrow_mut().withhold = true;
    let colors = [
        Color::new(0.2, 0.4, 1.0, 1.0),
        Color::new(0.1, 0.8, 0.3, 1.0),
        Color::new(1.0, 1.0, 0.2, 1.0),
        Color::new(0.7, 0.1, 0.8, 1.0),
    ];
    for (step, color) in colors.into_iter().enumerate() {
        recolour_changed(step % 3, color);
        host.push_event(Event::Submap(String::new()));
        // A bounded number of frames: an exhausted pool asks for the next one.
        for _ in 0..4 {
            host.run_loop(Duration::from_millis(2));
            host.run_pending_frames().expect("frames");
        }
    }
    let during: Vec<ShellImage> = session.record.borrow().images[start..].to_vec();
    let mut raws: Vec<vk::Image> = session
        .record
        .borrow()
        .images
        .iter()
        .map(|i| i.image)
        .collect();
    raws.sort_unstable();
    raws.dedup();
    assert_eq!(
        raws.len(),
        3,
        "the pool holds at most three images: {during:#?}"
    );
    assert_eq!(
        during.len(),
        2,
        "two changes found a free image, the others none: {during:#?}"
    );
    assert!(
        !session.record.borrow().withheld.is_empty(),
        "the host released images meanwhile"
    );
    let errors = LOGS.lock().map_or(0, |logs| {
        logs.iter()
            .filter(|(level, _)| *level == log::Level::Error)
            .count()
    });
    assert_eq!(errors, 0, "an exhausted pool is no error");

    // The releases arrive: the window repaints into a released image, with every change.
    session.record.borrow_mut().withhold = false;
    session.settle(|| session.record.borrow().images.len() > start + 2);
    let images = session.record.borrow().images.clone();
    let last = images.last().expect("an image");
    assert!(
        raws.contains(&last.image),
        "the repaint reuses a pool image"
    );
    assert_reuse_after_release(&session.record.borrow().events);
    assert_parity("pool exhaustion, after the releases", &session);
    println!(
        "    exhausted: {} images during, repainted into {:?}",
        during.len(),
        last.image
    );
    CHANGED.with(|c| c.borrow_mut().clear());
    session.stop();
}

/// `set_external_image` on a window without the embedded backend (its app stopped) fails with
/// `Unsupported`, and the caller draws through the scene.
fn external_image_needs_the_embedded_backend() {
    if !testing::device_or_skip() {
        return;
    }
    let host = full_host(320, 240, 1.0);
    let build: Rc<Build> = Rc::new(|app, made| {
        panel(
            app,
            made,
            Size::new(40.0, 20.0),
            Color::new(0.2, 0.3, 0.4, 1.0),
        )?;
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    let window = session.layer();
    session.stop();
    let pixel = [0u8; 4];
    let image = host
        .create_test_image(vk::Format::B8G8R8A8_UNORM, 2, 2, &pixel.repeat(4))
        .expect("an image");
    let refused = set_external_image(
        &window,
        Some(ExternalImage::new(image.shell_image(ImageId(0)))),
    );
    assert!(
        matches!(&refused, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::Unsupported),
        "{refused:?}"
    );
    drop(window);
}

fn kiosk_output_gets_nothing() {
    if !testing::device_or_skip() {
        return;
    }
    let mut options_ = FakeHostOptions::with_outputs(vec![OutputSpec::new("HEADLESS-1", 160, 120)]);
    options_.hidden_outputs = vec![OutputSpec::new("KIOSK-1", 160, 120)];
    let host = Rc::new(FakeHost::new(options_));
    let hidden = OutputId(2);
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(100.0, 40.0),
            Color::new(0.3, 0.3, 0.3, 1.0),
        )?;
        let _ = window;
        Ok(())
    });
    let session = Session::start(host.clone(), options(), build);
    session.settle(|| true);
    assert_eq!(
        host.scene(FIRST).len(),
        1,
        "the visible output shows the window"
    );
    assert!(host.scene(hidden).is_empty());
    assert!(matches!(
        host.frame(hidden),
        Err(FrameError::NoSuchOutput(_))
    ));
    let named = host
        .calls()
        .iter()
        .filter(|c| c.args.contains("OutputId(2)"))
        .map(|c| format!("{} {}", c.method, c.args))
        .collect::<Vec<_>>();
    assert!(
        named.is_empty(),
        "nothing names the hidden output: {named:?}"
    );
    assert!(!host.frame_pending(hidden));
    session.stop();
}

fn degraded_host_draws_nothing() {
    clear_log();
    let mut host_options =
        FakeHostOptions::with_outputs(vec![OutputSpec::new("HEADLESS-1", 160, 120)]);
    host_options.degraded = true;
    let host = Rc::new(FakeHost::new(host_options));
    let mut options = options();
    options.loop_driver = Some(Rc::new(FakeDriver(Rc::downgrade(&host))) as Rc<dyn LoopDriver>);
    let build: Rc<Build> = Rc::new(|app, made| {
        let window = panel(
            app,
            made,
            Size::new(100.0, 40.0),
            Color::new(0.3, 0.3, 0.3, 1.0),
        )?;
        rectangle(
            &window.content_item(),
            Rect::new(4.0, 4.0, 20.0, 20.0),
            Color::WHITE,
            0.0,
        );
        Ok(())
    });
    let session = Session::start(host.clone(), options, build);
    let mut wakes = 0;
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        wakes += host.run_loop(Duration::from_millis(20));
    }
    assert_eq!(info_lines("the host cannot take images yet"), 1);
    assert!(wakes < 30, "no busy loop ({wakes} wakes in 300 ms)");
    let scene = host.scene(FIRST);
    assert_eq!(scene.len(), 1, "the element is committed for input");
    assert_eq!(scene[0].image, None);
    assert!(host.images().is_empty());
    assert!(session.record.borrow().images.is_empty());
    assert!(matches!(host.frame(FIRST), Err(FrameError::Degraded)));
    let window = session.layer();
    let refused = set_external_image(&window, None);
    assert!(
        matches!(&refused, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::Unsupported),
        "{refused:?}"
    );
    assert_eq!(host.restarts(), 0);
    drop(window);
    session.stop();
}

fn main() {
    // SAFETY: the first statement of main; no other thread exists yet.
    let driver = unsafe { testing::select_driver(Some(Path::new(env!("CARGO_TARGET_TMPDIR")))) };
    let _ = log::set_boxed_logger(Box::new(Capture));
    log::set_max_level(log::LevelFilter::Info);
    println!("driver: {driver:?}");
    let cases: Vec<(&str, &dyn Fn())> = vec![
        ("rectangles", &rectangles),
        ("text", &text),
        ("image", &image),
        ("blur", &blur),
        ("popup", &popup),
        (
            "hdr_external_image_passes_through",
            &hdr_external_image_passes_through,
        ),
        (
            "memory_is_stable_and_images_are_reused_after_release",
            &memory_is_stable_and_images_are_reused_after_release,
        ),
        (
            "hidden_window_frees_its_images",
            &hidden_window_frees_its_images,
        ),
        (
            "pool_exhaustion_repaints_later",
            &pool_exhaustion_repaints_later,
        ),
        ("kiosk_output_gets_nothing", &kiosk_output_gets_nothing),
        ("degraded_host_draws_nothing", &degraded_host_draws_nothing),
        (
            "external_image_needs_the_embedded_backend",
            &external_image_needs_the_embedded_backend,
        ),
        (
            "external_image_survives_redraw",
            &external_image_survives_redraw,
        ),
    ];
    run_cases(&cases);
}
