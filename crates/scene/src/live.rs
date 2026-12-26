//! HyperTK, no upstream counterpart: frames another party produces into
//! renderer textures (window and output captures), shown without a CPU
//! copy.
//!
//! A producer (`hypertk-svc-wayland`'s capture) publishes [`LiveFrame`]s on
//! a [`LiveTexture`]; a consumer (`hypertk::CaptureView`) draws the current
//! frame as an `ImageNode` and takes a [`LiveDemand`] while it is shown, so
//! the producer captures only while something shows the frames. No GPU code
//! here: textures are the renderer's `TextureId`s.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;
use hypertk_core::geom::{Rect, Transform};

use crate::nodes::TextureId;

/// The transform the producer applied to the buffer contents
/// (`wl_output.transform`; ext-image-copy-capture's `transform` event,
/// hyprland-toplevel-export's and wlr-screencopy's `y_invert` flag =
/// [`BufferTransform::Flipped180`]). The upright picture is the buffer with
/// the inverse applied. Upright point `(s, t)` (normalised to `0..=1`) lies
/// at buffer point `buffer_point(s, t)`, as wlroots 0.20's
/// `wlr_box_transform` (MIT) transforms boxes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum BufferTransform {
    /// 0.
    #[default]
    Normal,
    /// 1: rotated 90° counter-clockwise.
    Rotate90,
    /// 2.
    Rotate180,
    /// 3.
    Rotate270,
    /// 4: mirrored around the vertical axis.
    Flipped,
    /// 5.
    Flipped90,
    /// 6: mirrored around the horizontal axis (y-inverted).
    Flipped180,
    /// 7.
    Flipped270,
}

impl BufferTransform {
    /// From the `wl_output.transform` value.
    pub fn from_wl(value: u32) -> Option<BufferTransform> {
        Some(match value {
            0 => BufferTransform::Normal,
            1 => BufferTransform::Rotate90,
            2 => BufferTransform::Rotate180,
            3 => BufferTransform::Rotate270,
            4 => BufferTransform::Flipped,
            5 => BufferTransform::Flipped90,
            6 => BufferTransform::Flipped180,
            7 => BufferTransform::Flipped270,
            _ => return None,
        })
    }

    /// The `wl_output.transform` value.
    pub fn to_wl(self) -> u32 {
        match self {
            BufferTransform::Normal => 0,
            BufferTransform::Rotate90 => 1,
            BufferTransform::Rotate180 => 2,
            BufferTransform::Rotate270 => 3,
            BufferTransform::Flipped => 4,
            BufferTransform::Flipped90 => 5,
            BufferTransform::Flipped180 => 6,
            BufferTransform::Flipped270 => 7,
        }
    }

    /// Whether width and height trade places (90° and 270°).
    pub fn swaps_axes(self) -> bool {
        self.to_wl() % 2 == 1
    }

    /// The upright size of a `width × height` buffer.
    pub fn upright_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// `(s, t, c)` coefficients of the upright point of buffer point
    /// `(u, v)`: `s = su·u + sv·v + s0`, `t = tu·u + tv·v + t0`.
    fn upright_coefficients(self) -> [f32; 6] {
        match self {
            BufferTransform::Normal => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            BufferTransform::Rotate90 => [0.0, 1.0, 0.0, -1.0, 0.0, 1.0],
            BufferTransform::Rotate180 => [-1.0, 0.0, 1.0, 0.0, -1.0, 1.0],
            BufferTransform::Rotate270 => [0.0, -1.0, 1.0, 1.0, 0.0, 0.0],
            BufferTransform::Flipped => [-1.0, 0.0, 1.0, 0.0, 1.0, 0.0],
            BufferTransform::Flipped90 => [0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
            BufferTransform::Flipped180 => [1.0, 0.0, 0.0, 0.0, -1.0, 1.0],
            BufferTransform::Flipped270 => [0.0, -1.0, 1.0, -1.0, 0.0, 1.0],
        }
    }

    /// Where upright point `(s, t)` lies in the buffer (both normalised to
    /// `0..=1`).
    pub fn buffer_point(self, s: f32, t: f32) -> (f32, f32) {
        match self {
            BufferTransform::Normal => (s, t),
            BufferTransform::Rotate90 => (1.0 - t, s),
            BufferTransform::Rotate180 => (1.0 - s, 1.0 - t),
            BufferTransform::Rotate270 => (t, 1.0 - s),
            BufferTransform::Flipped => (1.0 - s, t),
            BufferTransform::Flipped90 => (t, s),
            BufferTransform::Flipped180 => (s, 1.0 - t),
            BufferTransform::Flipped270 => (1.0 - t, 1.0 - s),
        }
    }

    /// The transform that maps an image node drawn at `(0, 0, width,
    /// height)` (the buffer's own orientation, in any unit) onto `target`
    /// upright: put the node under a `TransformNode` with it.
    pub fn display_transform(self, width: f32, height: f32, target: Rect) -> Transform {
        let [su, sv, s0, tu, tv, t0] = self.upright_coefficients();
        let (width, height) = (width.max(f32::MIN_POSITIVE), height.max(f32::MIN_POSITIVE));
        Transform {
            a: target.width * su / width,
            b: target.height * tu / width,
            c: target.width * sv / height,
            d: target.height * tv / height,
            e: target.x + target.width * s0,
            f: target.y + target.height * t0,
        }
    }
}

/// One published frame.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct LiveFrame {
    /// The renderer texture that holds it.
    pub texture: TextureId,
    /// The buffer size in texels.
    pub size: (u32, u32),
    /// The transform the producer applied to the contents.
    pub transform: BufferTransform,
    /// Bumped by the producer for every frame (a new frame may reuse a
    /// texture of the ring).
    pub serial: u64,
}

impl LiveFrame {
    /// The upright size in texels.
    pub fn upright_size(&self) -> (u32, u32) {
        self.transform.upright_size(self.size.0, self.size.1)
    }
}

type FrameCallback = Rc<RefCell<dyn FnMut(Option<&LiveFrame>)>>;
type DemandCallback = Rc<RefCell<dyn FnMut(usize)>>;

#[derive(Default)]
struct LiveInner {
    frame: Cell<Option<LiveFrame>>,
    demand: Cell<usize>,
    next_id: Cell<u64>,
    frame_callbacks: RefCell<Vec<(u64, FrameCallback)>>,
    demand_callbacks: RefCell<Vec<(u64, DemandCallback)>>,
}

/// A stream of frames in renderer textures. Cheap to clone (shared);
/// `!Send`. Callbacks run in subscription order, never while a borrow is
/// held; they may subscribe, unsubscribe or publish (the nested change runs
/// its callbacks after the current round).
#[derive(Clone, Default)]
pub struct LiveTexture {
    inner: Rc<LiveInner>,
}

impl PartialEq for LiveTexture {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for LiveTexture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveTexture")
            .field("frame", &self.inner.frame.get())
            .field("demand", &self.inner.demand.get())
            .finish()
    }
}

fn next_id(inner: &LiveInner) -> u64 {
    let id = inner.next_id.get() + 1;
    inner.next_id.set(id);
    id
}

impl LiveTexture {
    /// An empty stream.
    pub fn new() -> LiveTexture {
        LiveTexture::default()
    }

    /// The current frame.
    pub fn frame(&self) -> Option<LiveFrame> {
        self.inner.frame.get()
    }

    /// Publishes a frame (`None`: nothing to show); the frame callbacks run
    /// when it differs from the current one.
    pub fn set_frame(&self, frame: Option<LiveFrame>) {
        if self.inner.frame.replace(frame) == frame {
            return;
        }
        let callbacks: Vec<(u64, FrameCallback)> = self.inner.frame_callbacks.borrow().clone();
        for (id, callback) in callbacks {
            let present = self
                .inner
                .frame_callbacks
                .borrow()
                .iter()
                .any(|(other, _)| *other == id);
            if !present {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(frame.as_ref());
            }
        }
    }

    /// Calls `callback` after each new frame (consumers: redraw).
    pub fn subscribe(&self, callback: impl FnMut(Option<&LiveFrame>) + 'static) -> Subscription {
        let id = next_id(&self.inner);
        let callback: FrameCallback = Rc::new(RefCell::new(callback));
        self.inner.frame_callbacks.borrow_mut().push((id, callback));
        let weak: Weak<LiveInner> = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                let removed = {
                    let mut callbacks = inner.frame_callbacks.borrow_mut();
                    callbacks
                        .iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| callbacks.remove(index))
                };
                drop(removed);
            }
        })
    }

    /// How many [`LiveDemand`]s are held.
    pub fn demand_count(&self) -> usize {
        self.inner.demand.get()
    }

    /// Registers a consumer that shows the frames; the count drops when the
    /// guard is dropped. The demand callbacks run on every change.
    pub fn demand(&self) -> LiveDemand {
        self.change_demand(1);
        LiveDemand {
            texture: Rc::downgrade(&self.inner),
        }
    }

    /// Calls `callback` with the new demand count after each change
    /// (producers: start or pause capturing).
    pub fn subscribe_demand(&self, callback: impl FnMut(usize) + 'static) -> Subscription {
        let id = next_id(&self.inner);
        let callback: DemandCallback = Rc::new(RefCell::new(callback));
        self.inner
            .demand_callbacks
            .borrow_mut()
            .push((id, callback));
        let weak: Weak<LiveInner> = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                let removed = {
                    let mut callbacks = inner.demand_callbacks.borrow_mut();
                    callbacks
                        .iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| callbacks.remove(index))
                };
                drop(removed);
            }
        })
    }

    fn change_demand(&self, delta: isize) {
        change_demand(&self.inner, delta);
    }
}

fn change_demand(inner: &Rc<LiveInner>, delta: isize) {
    let count = inner.demand.get().saturating_add_signed(delta);
    inner.demand.set(count);
    let callbacks: Vec<(u64, DemandCallback)> = inner.demand_callbacks.borrow().clone();
    for (id, callback) in callbacks {
        let present = inner
            .demand_callbacks
            .borrow()
            .iter()
            .any(|(other, _)| *other == id);
        if !present {
            continue;
        }
        if let Ok(mut callback) = callback.try_borrow_mut() {
            callback(count);
        }
    }
}

/// A consumer's claim that it shows a [`LiveTexture`]'s frames; dropping it
/// withdraws the claim. `!Send`.
#[must_use = "dropping a LiveDemand withdraws it at once"]
pub struct LiveDemand {
    texture: Weak<LiveInner>,
}

impl fmt::Debug for LiveDemand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveDemand").finish_non_exhaustive()
    }
}

impl Drop for LiveDemand {
    fn drop(&mut self) {
        if let Some(inner) = self.texture.upgrade() {
            change_demand(&inner, -1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertk_core::geom::Point;

    const ALL: [BufferTransform; 8] = [
        BufferTransform::Normal,
        BufferTransform::Rotate90,
        BufferTransform::Rotate180,
        BufferTransform::Rotate270,
        BufferTransform::Flipped,
        BufferTransform::Flipped90,
        BufferTransform::Flipped180,
        BufferTransform::Flipped270,
    ];

    #[test]
    fn wl_values_round_trip() {
        for transform in ALL {
            assert_eq!(BufferTransform::from_wl(transform.to_wl()), Some(transform));
        }
        assert_eq!(BufferTransform::from_wl(8), None);
        assert_eq!(BufferTransform::Rotate90.upright_size(30, 20), (20, 30));
        assert_eq!(BufferTransform::Flipped180.upright_size(30, 20), (30, 20));
    }

    /// wlroots 0.20.2 `util/box.c` `wlr_box_transform` on a 1×1 box at
    /// (x, y) of a W×H space, in normalised form (the box's corner moves
    /// with it): 90: (H − y − 1, x); 180: (W − x − 1, H − y − 1); 270:
    /// (y, W − x − 1); flipped: (W − x − 1, y); flipped_90: (y, x);
    /// flipped_180: (x, H − y − 1); flipped_270: (H − y − 1, W − x − 1).
    #[test]
    fn buffer_points_follow_wlr_box_transform() {
        // A pixel at (1, 0) of a 4×2 upright picture, in pixel centres.
        let (w, h) = (4.0f32, 2.0f32);
        let (x, y) = (1.0f32, 0.0f32);
        let (s, t) = ((x + 0.5) / w, (y + 0.5) / h);
        let expect = |transform: BufferTransform| -> (f32, f32) {
            // The buffer is H×W for the rotations by 90° and 270°.
            let (bw, bh) = if transform.swaps_axes() {
                (h, w)
            } else {
                (w, h)
            };
            let (bx, by) = match transform {
                BufferTransform::Normal => (x, y),
                BufferTransform::Rotate90 => (h - y - 1.0, x),
                BufferTransform::Rotate180 => (w - x - 1.0, h - y - 1.0),
                BufferTransform::Rotate270 => (y, w - x - 1.0),
                BufferTransform::Flipped => (w - x - 1.0, y),
                BufferTransform::Flipped90 => (y, x),
                BufferTransform::Flipped180 => (x, h - y - 1.0),
                BufferTransform::Flipped270 => (h - y - 1.0, w - x - 1.0),
            };
            ((bx + 0.5) / bw, (by + 0.5) / bh)
        };
        for transform in ALL {
            let (u, v) = transform.buffer_point(s, t);
            let (eu, ev) = expect(transform);
            assert!(
                (u - eu).abs() < 1e-6 && (v - ev).abs() < 1e-6,
                "{transform:?}"
            );
        }
    }

    #[test]
    fn display_transform_inverts_the_buffer_transform() {
        let target = Rect::new(10.0, 20.0, 40.0, 30.0);
        for transform in ALL {
            // A buffer of 8×6 texels upright (6×8 when rotated by 90°/270°).
            let (bw, bh) = if transform.swaps_axes() {
                (6.0, 8.0)
            } else {
                (8.0, 6.0)
            };
            let matrix = transform.display_transform(bw, bh, target);
            for (s, t) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.25, 0.75)] {
                let (u, v) = transform.buffer_point(s, t);
                let shown = matrix.map_point(Point::new(u * bw, v * bh));
                let expected =
                    Point::new(target.x + s * target.width, target.y + t * target.height);
                assert!(
                    (shown.x - expected.x).abs() < 1e-4 && (shown.y - expected.y).abs() < 1e-4,
                    "{transform:?} ({s}, {t}): {shown:?} != {expected:?}"
                );
            }
        }
    }

    #[test]
    fn frames_and_demand_notify() {
        let texture = LiveTexture::new();
        let frames = Rc::new(RefCell::new(Vec::new()));
        let sink = frames.clone();
        let _frames = texture.subscribe(move |frame| sink.borrow_mut().push(frame.copied()));
        let demands = Rc::new(RefCell::new(Vec::new()));
        let sink = demands.clone();
        let _demands = texture.subscribe_demand(move |count| sink.borrow_mut().push(count));
        let frame = LiveFrame {
            texture: TextureId(7),
            size: (8, 6),
            transform: BufferTransform::Flipped180,
            serial: 1,
        };
        texture.set_frame(Some(frame));
        texture.set_frame(Some(frame));
        texture.set_frame(None);
        assert_eq!(*frames.borrow(), [Some(frame), None]);
        let first = texture.demand();
        let second = texture.demand();
        assert_eq!(texture.demand_count(), 2);
        drop(first);
        drop(second);
        assert_eq!(*demands.borrow(), [1, 2, 1, 0]);
        assert_eq!(texture.clone(), texture);
    }
}
