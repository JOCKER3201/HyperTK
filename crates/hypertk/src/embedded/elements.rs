//! HyperTK, no upstream counterpart: windows as the compositor's scene
//! elements (docs/EMBEDDED.md sections 5.4 and 5.5).
//!
//! Every mapped layer, lock and popup window of the embedded app is one
//! `Element` on its output, with an id allocated per app and kept for the
//! window's life. Placement follows layer-shell's: per output, windows with
//! an exclusive zone are placed first, in creation order, each shrinking the
//! usable area by its zone plus its margin on that edge (their sum per edge
//! is the shell's reserved area, `Host::set_reserved_area`); windows without
//! one are placed in what is left, and those with zone −1 on the whole
//! output. Anchors, margins and size resolve to the output-local rectangle,
//! which gives the window its size; the output's scale is its scale.
//!
//! Layers: `Background` and `Bottom` → `Desktop`, `Top` → `Panel`,
//! `Overlay` → `Overlay`, a raised window → `Raised`; lock windows cover
//! their output on `Overlay` with `lock_screen`; popups sit in their
//! parent's layer one `z` above it, placed by the positioner rules against
//! the parent and slid into the output. `z` is the window's own or 0, and
//! equal `z` keeps creation order (the commit's order). The input region
//! maps to `InputRegion` (none set: the whole element; empty: none).
//!
//! The element lists are committed with `Host::commit_scene` when they
//! change; with a device, `Shell::render` draws the dirty windows of its
//! output and returns their images with the commit that shows them.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::{Insets, Rect, Size};
use hypertk_wayland_client::Proxy;
use hyperwm_embed::geometry::{Edges, Rect as EmbedRect};
use hyperwm_embed::render::{FrameContext, RenderOutcome, ShellImage};
use hyperwm_embed::scene::{Element, ElementRole, InputRegion, SceneCommit, SceneLayer};
use hyperwm_embed::{ElementId, HostError, ImageId, OutputId};

use super::draw::{self, ExternalImage};
use super::images::WindowImages;
use super::{Backend, FrameMode};
use crate::layer_window::{Anchors, KeyboardInteractivity, Layer, LayerWindow};
use crate::lock::LockRole;
use crate::popup::{ConstraintAdjustment, PopupEdge, PopupRole};
use crate::reactive::untracked;
use crate::window::{WeakWindow, Window, WindowKind};

/// The backend's record of one window.
pub(crate) struct WindowRecord {
    pub(crate) window: WeakWindow,
    pub(crate) element: ElementId,
    pub(crate) mapped: bool,
    pub(crate) output: Option<OutputId>,
    pub(crate) layer: SceneLayer,
    pub(crate) z: i32,
    pub(crate) role: ElementRole,
    pub(crate) lock_screen: bool,
    /// Output-local logical rectangle.
    pub(crate) rect: Rect,
    pub(crate) input: InputRegion,
    /// The image the element shows.
    pub(crate) image: Option<ImageId>,
    pub(crate) images: WindowImages,
    pub(crate) external: Option<ExternalImage>,
    /// The id under which `external` was handed to the host: it is handed
    /// over once and stays the window's content until replaced or cleared.
    pub(crate) external_sent: Option<ImageId>,
    /// The window wants a frame.
    pub(crate) dirty: bool,
}

/// The windows' elements and what was committed.
#[derive(Default)]
pub(crate) struct SceneState {
    pub(crate) records: Vec<WindowRecord>,
    committed: BTreeMap<OutputId, Vec<Element>>,
    /// Outputs whose element list the host refused (`commit_scene` and
    /// `schedule_frame` both `NotSupported`): `committed` holds it only to
    /// stop retrying, and the next `Shell::render` commits it.
    refused: BTreeSet<OutputId>,
    /// The refusal was logged.
    refusal_logged: bool,
    reserved: BTreeMap<OutputId, Edges>,
    next_element: u64,
    layout_dirty: bool,
}

impl SceneState {
    pub(crate) fn record(&self, window: &Window) -> Option<&WindowRecord> {
        self.records
            .iter()
            .find(|r| r.window.upgrade().as_ref() == Some(window))
    }

    fn record_mut(&mut self, window: &Window) -> Option<&mut WindowRecord> {
        self.records
            .iter_mut()
            .find(|r| r.window.upgrade().as_ref() == Some(window))
    }

    /// Forgets every record (the shell object goes).
    pub(crate) fn clear(&mut self) {
        for record in &mut self.records {
            record.images.clear();
        }
        self.records.clear();
        self.committed.clear();
        self.refused.clear();
    }

    /// The committed elements of `output` (input routing).
    pub(crate) fn committed(&self, output: OutputId) -> &[Element] {
        self.committed.get(&output).map_or(&[], Vec::as_slice)
    }
}

/// A snapshot of every live window's element (`EmbeddedContext::elements`):
/// the last committed scene of each output, plus the windows that are not
/// in it (hidden or not committed yet) at their last placement with
/// `visible` false. Ordered by output id, layer and `z`.
pub(crate) fn snapshot(backend: &Backend) -> Vec<super::ElementSnapshot> {
    let outputs = backend.outputs.borrow();
    let scene = backend.scene.borrow();
    // (output, record index, element z, snapshot)
    let mut entries: Vec<(OutputId, usize, i32, super::ElementSnapshot)> = Vec::new();
    for (index, record) in scene.records.iter().enumerate() {
        let Some(output) = record.output else {
            continue;
        };
        let Some(window) = record.window.upgrade() else {
            continue;
        };
        if window.is_closed() {
            continue;
        }
        let Some(info) = outputs.iter().find(|o| o.id == output) else {
            continue;
        };
        let committed = scene
            .committed(output)
            .iter()
            .find(|e| e.id == record.element);
        let (layer, z, rect, lock_screen, visible) = match committed {
            Some(element) => (
                element.layer,
                element.z,
                Rect::new(
                    element.rect.x as f32,
                    element.rect.y as f32,
                    element.rect.width as f32,
                    element.rect.height as f32,
                ),
                element.lock_screen,
                element.visible,
            ),
            None => (
                record.layer,
                record.z,
                record.rect,
                record.lock_screen,
                false,
            ),
        };
        let keyboard = match window.kind() {
            WindowKind::Layer => LayerWindow::from_window(&window)
                .map(|layer| untracked(|| layer.props().keyboard.get()))
                .unwrap_or_default(),
            WindowKind::Lock => KeyboardInteractivity::Exclusive,
            WindowKind::Popup | WindowKind::Toplevel => KeyboardInteractivity::None,
        };
        entries.push((
            output,
            index,
            z,
            super::ElementSnapshot {
                output: info.name.clone(),
                layer,
                name: window.title(),
                rect,
                visible,
                z: 0,
                lock_screen,
                keyboard,
            },
        ));
    }
    // Back to front: the host's order is `z`, then the commit's (creation)
    // order; `z` of the snapshot is the rank in that order.
    entries.sort_by_key(|entry| (entry.0, entry.3.layer, entry.2, entry.1));
    let mut rank = 0u32;
    let mut previous: Option<(OutputId, SceneLayer)> = None;
    entries
        .into_iter()
        .map(|(output, _, _, mut snapshot)| {
            let key = (output, snapshot.layer);
            if previous == Some(key) {
                rank += 1;
            } else {
                rank = 0;
                previous = Some(key);
            }
            snapshot.z = rank;
            snapshot
        })
        .collect()
}

/// Maps `window` (section 5.4): its record, placement and identity proxy.
pub(crate) fn map(backend: &Rc<Backend>, window: &Window) -> Result<Proxy, crate::Error> {
    let Some(app) = backend.app() else {
        return Err(crate::Error::Io(std::io::Error::from(
            std::io::ErrorKind::NotConnected,
        )));
    };
    {
        let mut scene = backend.scene.borrow_mut();
        match scene.record_mut(window) {
            Some(record) => record.mapped = true,
            None => {
                scene.next_element += 1;
                let element = ElementId(scene.next_element);
                scene.records.push(WindowRecord {
                    window: window.downgrade(),
                    element,
                    mapped: true,
                    output: None,
                    layer: SceneLayer::Desktop,
                    z: 0,
                    role: ElementRole::Plain,
                    lock_screen: false,
                    rect: Rect::ZERO,
                    input: InputRegion::Full,
                    image: None,
                    images: WindowImages::default(),
                    external: None,
                    external_sent: None,
                    dirty: true,
                });
            }
        }
        scene.layout_dirty = true;
    }
    layout(backend);
    Ok(app.connection().display().create_wrapper())
}

/// Removes `window`'s element (its record and element id stay).
pub(crate) fn unmap(backend: &Rc<Backend>, window: &Window) {
    let mut scene = backend.scene.borrow_mut();
    if let Some(record) = scene.record_mut(window) {
        record.mapped = false;
        record.dirty = false;
        record.image = None;
    }
    scene.layout_dirty = true;
}

/// Something that places a window changed.
pub(crate) fn changed(backend: &Rc<Backend>) {
    backend.scene.borrow_mut().layout_dirty = true;
}

/// The outputs changed: every window is placed again.
pub(crate) fn outputs_changed(backend: &Rc<Backend>) {
    changed(backend);
}

/// An output went away: its layer windows are closed (as the compositor
/// closes layer surfaces), the rest follows.
pub(crate) fn output_removed(backend: &Rc<Backend>, output: OutputId) {
    let windows: Vec<Window> = {
        let mut scene = backend.scene.borrow_mut();
        scene.committed.remove(&output);
        scene.reserved.remove(&output);
        scene.layout_dirty = true;
        scene
            .records
            .iter()
            .filter(|r| r.mapped && r.output == Some(output))
            .filter_map(|r| r.window.upgrade())
            .collect()
    };
    for window in windows {
        if let Some(layer) = LayerWindow::from_window(&window) {
            layer.embedded_closed();
        }
    }
}

/// `window` wants a frame (section 5.5).
pub(crate) fn needs_frame(backend: &Rc<Backend>, window: &Window) {
    if let Some(output) = mark_dirty(backend, window) {
        backend.want_frame(output);
    }
}

/// Marks a mapped `window` for the next frame of its output; that output.
fn mark_dirty(backend: &Rc<Backend>, window: &Window) -> Option<OutputId> {
    let mut scene = backend.scene.borrow_mut();
    let record = scene.record_mut(window)?;
    if !record.mapped {
        return None;
    }
    record.dirty = true;
    record.output
}

/// Every window repaints (the device appeared).
pub(crate) fn damage_all(backend: &Rc<Backend>) {
    let windows: Vec<Window> = backend
        .scene
        .borrow()
        .records
        .iter()
        .filter(|r| r.mapped)
        .filter_map(|r| r.window.upgrade())
        .collect();
    for window in windows {
        window.damage_all();
    }
}

/// The compositor released one of the windows' images.
pub(crate) fn image_released(backend: &Rc<Backend>, image: ImageId) {
    let mut scene = backend.scene.borrow_mut();
    for record in &mut scene.records {
        if record.images.released(image) {
            return;
        }
    }
}

/// Sets or clears a layer window's external image (the hook of
/// `set_external_image`).
pub(crate) fn set_external(backend: &Rc<Backend>, window: &Window, image: Option<ExternalImage>) {
    {
        let mut scene = backend.scene.borrow_mut();
        let Some(record) = scene.record_mut(window) else {
            return;
        };
        record.external = image;
        record.external_sent = None;
    }
    window.damage_all();
}

/// Places the windows again when something changed, commits the element
/// lists that changed and the reserved areas.
pub(crate) fn flush(backend: &Rc<Backend>) {
    if backend.scene.borrow().layout_dirty {
        layout(backend);
    }
    let outputs: Vec<OutputId> = backend.outputs.borrow().iter().map(|o| o.id).collect();
    for output in outputs {
        let elements = elements_of(&backend.scene.borrow(), output);
        let unchanged = backend.scene.borrow().committed(output) == elements.as_slice();
        if unchanged {
            continue;
        }
        match backend
            .host
            .commit_scene(SceneCommit::new(output, elements.clone()))
        {
            Ok(()) => {
                backend
                    .scene
                    .borrow_mut()
                    .committed
                    .insert(output, elements);
            }
            Err(HostError::NotSupported(_)) if backend.frame_mode.get() == FrameMode::Timer => {
                // No `render` either (`schedule_frame` answered
                // `NotSupported`): asking for frames would only keep the
                // fallback timer running.
                let mut scene = backend.scene.borrow_mut();
                if !std::mem::replace(&mut scene.refusal_logged, true) {
                    log::info!(
                        "the host neither takes scene commits nor schedules frames; \
                         the shell's windows are not shown"
                    );
                }
                scene.refused.insert(output);
                scene.committed.insert(output, elements);
            }
            Err(HostError::NotSupported(_)) => {
                // Elements commit only through `render` then.
                backend.want_frame(output);
            }
            Err(e) => {
                log::debug!("the scene of output {} was not committed: {e}", output.0);
                backend
                    .scene
                    .borrow_mut()
                    .committed
                    .insert(output, elements);
            }
        }
    }
}

/// The element list of `output`, in creation order.
fn elements_of(scene: &SceneState, output: OutputId) -> Vec<Element> {
    scene
        .records
        .iter()
        .filter(|r| r.mapped && r.output == Some(output))
        .filter(|r| r.window.upgrade().is_some_and(|w| !w.is_closed()))
        .map(|r| {
            let mut element = Element::new(r.element, r.layer, embed_rect(r.rect));
            element.z = r.z;
            element.role = r.role;
            element.lock_screen = r.lock_screen;
            element.image = r.image;
            element.input = r.input.clone();
            element
        })
        .collect()
}

fn embed_rect(rect: Rect) -> EmbedRect {
    EmbedRect {
        x: f64::from(rect.x),
        y: f64::from(rect.y),
        width: f64::from(rect.width),
        height: f64::from(rect.height),
    }
}

/// `Shell::render` of one output: frame passes and draws of its dirty
/// windows, their images, and the commit when the element list changed.
pub(crate) fn render(backend: &Rc<Backend>, frame: &FrameContext) -> RenderOutcome {
    let time = if frame.predicted_presentation.is_zero() {
        crate::window::monotonic_now()
    } else {
        frame.predicted_presentation
    };
    let mut outcome = RenderOutcome::default();
    let gpu = backend.gpu();
    for window in take_dirty(backend, frame.output) {
        let renderer = gpu.as_ref().map(|gpu| gpu.renderer.clone());
        let last_presented = super::frames::feedback(frame.output);
        let Some(pass) = window.embedded_frame(time, last_presented, renderer.as_deref()) else {
            continue;
        };
        if pass.animating {
            // A new frame request: the window runs again in the frame that
            // `needs_frame` asks the host for.
            mark_dirty(backend, &window);
            outcome.needs_frame = true;
        }
        let Some(gpu) = &gpu else {
            continue;
        };
        let external_shown = backend
            .scene
            .borrow()
            .record(&window)
            .is_some_and(|r| r.external.is_some() && r.external_sent.is_some());
        if external_shown {
            // Handed over already: handing the same image over again under
            // a new id would release it while the host still reads it.
            continue;
        }
        let external = backend
            .scene
            .borrow_mut()
            .record_mut(&window)
            .and_then(|r| r.external.take());
        if let Some(mut external) = external {
            let id = backend.next_image_id();
            let mut image: ShellImage = external.image.clone();
            image.id = id;
            if let Some(callback) = external.on_released.take() {
                backend.on_external_released(id, callback);
            }
            // The external image stays the window's content until replaced.
            external.image.id = id;
            if let Some(record) = backend.scene.borrow_mut().record_mut(&window) {
                record.image = Some(id);
                record.external = Some(external);
                record.external_sent = Some(id);
            }
            outcome.images.push(image);
            continue;
        }
        if pass.damage.is_empty() && !pass.animating {
            let has_image = backend
                .scene
                .borrow()
                .record(&window)
                .is_some_and(|r| r.image.is_some());
            if has_image {
                continue;
            }
        }
        let mut images = backend
            .scene
            .borrow_mut()
            .record_mut(&window)
            .map(|r| std::mem::take(&mut r.images))
            .unwrap_or_default();
        let id = backend.next_image_id();
        let drawn = draw::draw_window(gpu, &window, &pass, &mut images, id);
        if let Some(record) = backend.scene.borrow_mut().record_mut(&window) {
            record.images = images;
            if let Some(image) = &drawn {
                record.image = Some(image.id);
            }
        }
        if let Some(image) = drawn {
            outcome.images.push(image);
        }
    }
    if backend.scene.borrow().layout_dirty {
        layout(backend);
    }
    let elements = elements_of(&backend.scene.borrow(), frame.output);
    let changed = {
        let mut scene = backend.scene.borrow_mut();
        let refused = scene.refused.remove(&frame.output);
        refused || scene.committed(frame.output) != elements.as_slice()
    };
    if changed {
        backend
            .scene
            .borrow_mut()
            .committed
            .insert(frame.output, elements.clone());
        outcome.commit = Some(SceneCommit::new(frame.output, elements));
    }
    outcome
}

/// The frame passes of `output`'s dirty windows without drawing (the timer
/// fallback, section 5.5); whether one animates.
pub(crate) fn frame_passes(backend: &Rc<Backend>, output: OutputId, time: Duration) -> bool {
    let mut animating = false;
    for window in take_dirty(backend, output) {
        if let Some(pass) = window.embedded_frame(time, None, None)
            && pass.animating
        {
            // A new frame request: the next tick runs the window again.
            animating = true;
            needs_frame(backend, &window);
        }
    }
    animating
}

/// The dirty windows of `output`, marked clean.
fn take_dirty(backend: &Rc<Backend>, output: OutputId) -> Vec<Window> {
    let mut scene = backend.scene.borrow_mut();
    scene
        .records
        .iter_mut()
        .filter(|r| r.mapped && r.dirty && r.output == Some(output))
        .filter_map(|r| {
            r.dirty = false;
            r.window.upgrade()
        })
        .collect()
}

/// What placing one window needs.
enum Placement {
    Layer {
        layer: Layer,
        anchors: Anchors,
        size: Size,
        exclusive_zone: i32,
        exclusive_edge: Option<Anchors>,
        margins: Insets,
        raised: bool,
        z: Option<i32>,
        role: ElementRole,
    },
    Lock,
    Popup {
        parent: Window,
        options: crate::popup::PopupOptions,
    },
}

/// An edge of an output.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}

/// Places every mapped window (module documentation) and configures those
/// whose size or scale changed.
pub(crate) fn layout(backend: &Rc<Backend>) {
    let Some(app) = backend.app() else {
        return;
    };
    let outputs = backend.outputs.borrow().clone();
    let fallback_output = backend
        .focused_output
        .get()
        .filter(|id| outputs.iter().any(|o| o.id == *id))
        .or_else(|| outputs.first().map(|o| o.id));
    let windows: Vec<(usize, Window)> = {
        let mut scene = backend.scene.borrow_mut();
        scene.layout_dirty = false;
        scene
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.mapped)
            .filter_map(|(i, r)| r.window.upgrade().map(|w| (i, w)))
            .collect()
    };
    // What each window asks for, read outside the scene's borrow.
    let mut placements: Vec<(usize, Window, Option<OutputId>, Placement)> = Vec::new();
    for (index, window) in windows {
        let placement = match window.kind() {
            WindowKind::Layer => {
                let Some(layer) = LayerWindow::from_window(&window) else {
                    continue;
                };
                let props = layer.props();
                untracked(|| Placement::Layer {
                    layer: props.layer.get(),
                    anchors: props.anchors.get(),
                    size: props.size.get(),
                    exclusive_zone: props.exclusive_zone.get(),
                    exclusive_edge: props.exclusive_edge.get(),
                    margins: props.margins.get(),
                    raised: props.raised.get(),
                    z: props.z.get(),
                    role: props.role.get(),
                })
            }
            WindowKind::Lock => Placement::Lock,
            WindowKind::Popup => {
                let Some(role) = window.typed_role::<PopupRole>() else {
                    continue;
                };
                let Some(parent) = role.parent() else {
                    continue;
                };
                Placement::Popup {
                    parent,
                    options: role.options(),
                }
            }
            WindowKind::Toplevel => continue,
        };
        // Popups take their parent's output.
        let output = if matches!(placement, Placement::Popup { .. }) {
            None
        } else {
            let screen = untracked(|| window.screen());
            match screen.and_then(|s| s.output_id()) {
                Some(output) => Some(output),
                None => {
                    let output = fallback_output;
                    if let Some(screen) = output.and_then(|o| app.screens().by_output(o)) {
                        window.screen_prop().set(Some(screen));
                    }
                    output
                }
            }
        };
        placements.push((index, window, output, placement));
    }

    // Exclusive zones first, per output, in creation order.
    let mut usable: BTreeMap<OutputId, Rect> = BTreeMap::new();
    let mut reserved: BTreeMap<OutputId, Edges> = BTreeMap::new();
    for output in &outputs {
        usable.insert(
            output.id,
            Rect::new(
                0.0,
                0.0,
                output.logical_size.width as f32,
                output.logical_size.height as f32,
            ),
        );
        reserved.insert(output.id, Edges::default());
    }
    let mut rects: BTreeMap<usize, (Rect, OutputId, SceneLayer, i32, ElementRole, bool)> =
        BTreeMap::new();
    for (index, _, output, placement) in &placements {
        let (Some(output), Placement::Layer { exclusive_zone, .. }) = (output, placement) else {
            continue;
        };
        if *exclusive_zone <= 0 {
            continue;
        }
        let Some(area) = usable.get(output).copied() else {
            continue;
        };
        let Placement::Layer {
            anchors,
            size,
            exclusive_edge,
            margins,
            ..
        } = placement
        else {
            continue;
        };
        let rect = layer_rect(area, *anchors, *size, *margins);
        rects.insert(*index, layer_meta(rect, *output, placement));
        if let Some(edge) = exclusive_edge_of(*anchors, *exclusive_edge) {
            let zone = *exclusive_zone as f32;
            let area = usable.get_mut(output).expect("an output's area");
            let edges = reserved.get_mut(output).expect("an output's edges");
            match edge {
                Edge::Top => {
                    let amount = zone + margins.top;
                    area.y += amount;
                    area.height = (area.height - amount).max(0.0);
                    edges.top += amount.round() as i32;
                }
                Edge::Bottom => {
                    let amount = zone + margins.bottom;
                    area.height = (area.height - amount).max(0.0);
                    edges.bottom += amount.round() as i32;
                }
                Edge::Left => {
                    let amount = zone + margins.left;
                    area.x += amount;
                    area.width = (area.width - amount).max(0.0);
                    edges.left += amount.round() as i32;
                }
                Edge::Right => {
                    let amount = zone + margins.right;
                    area.width = (area.width - amount).max(0.0);
                    edges.right += amount.round() as i32;
                }
            }
        }
    }
    // The other layer windows and the lock windows.
    for (index, _, output, placement) in &placements {
        let Some(output) = output else {
            continue;
        };
        let Some(info) = outputs.iter().find(|o| o.id == *output) else {
            continue;
        };
        let full = Rect::new(
            0.0,
            0.0,
            info.logical_size.width as f32,
            info.logical_size.height as f32,
        );
        match placement {
            Placement::Layer {
                anchors,
                size,
                exclusive_zone,
                margins,
                ..
            } if *exclusive_zone <= 0 => {
                let area = if *exclusive_zone < 0 {
                    full
                } else {
                    usable.get(output).copied().unwrap_or(full)
                };
                let rect = layer_rect(area, *anchors, *size, *margins);
                rects.insert(*index, layer_meta(rect, *output, placement));
            }
            Placement::Lock => {
                rects.insert(
                    *index,
                    (
                        full,
                        *output,
                        SceneLayer::Overlay,
                        0,
                        ElementRole::Plain,
                        true,
                    ),
                );
            }
            _ => {}
        }
    }
    // Popups, after their parents (created earlier).
    for (index, window, _, placement) in &placements {
        let Placement::Popup { parent, options } = placement else {
            continue;
        };
        let parent_index = placements
            .iter()
            .find(|(_, w, _, _)| w == parent)
            .map(|(i, _, _, _)| *i);
        let Some(&(parent_rect, output, layer, z, _, lock_screen)) =
            parent_index.and_then(|i| rects.get(&i))
        else {
            continue;
        };
        let Some(info) = outputs.iter().find(|o| o.id == output) else {
            continue;
        };
        let bounds = Rect::new(
            0.0,
            0.0,
            info.logical_size.width as f32,
            info.logical_size.height as f32,
        );
        let rect = popup_rect(parent_rect, options, bounds);
        if let Some(role) = window.typed_role::<PopupRole>() {
            role.set_geometry(Rect::new(
                rect.x - parent_rect.x,
                rect.y - parent_rect.y,
                rect.width,
                rect.height,
            ));
        }
        rects.insert(
            *index,
            (
                rect,
                output,
                layer,
                z.saturating_add(1),
                ElementRole::Plain,
                lock_screen,
            ),
        );
    }

    // Store, then configure outside the borrow.
    let mut configures = Vec::new();
    {
        let mut scene = backend.scene.borrow_mut();
        for (index, window, _, _) in &placements {
            let Some(&(rect, output, layer, z, role, lock_screen)) = rects.get(index) else {
                continue;
            };
            let input = match window.input_region_untracked() {
                None => InputRegion::Full,
                Some(rects) if rects.is_empty() => InputRegion::None,
                Some(rects) => InputRegion::Rects(
                    rects
                        .iter()
                        .map(|r| {
                            embed_rect(Rect::new(r.x + rect.x, r.y + rect.y, r.width, r.height))
                        })
                        .collect(),
                ),
            };
            let record = &mut scene.records[*index];
            if record.output != Some(output) {
                record.dirty = true;
            }
            record.rect = rect;
            record.output = Some(output);
            record.layer = layer;
            record.z = z;
            record.role = role;
            record.lock_screen = lock_screen;
            record.input = input;
            let scale = outputs
                .iter()
                .find(|o| o.id == output)
                .map_or(1.0, |o| o.scale);
            configures.push((window.clone(), rect.size(), scale));
        }
    }
    for (window, size, scale) in configures {
        window.embedded_configure(size, scale);
    }
    // The shell's reserved areas.
    for (output, edges) in reserved {
        let changed = backend.scene.borrow().reserved.get(&output) != Some(&edges);
        if !changed {
            continue;
        }
        let first = !backend.scene.borrow().reserved.contains_key(&output);
        backend.scene.borrow_mut().reserved.insert(output, edges);
        if first && edges == Edges::default() {
            continue;
        }
        if let Err(e) = backend.host.set_reserved_area(output, edges) {
            backend.host_error("set_reserved_area", &e, log::Level::Debug);
        }
    }
}

/// The scene metadata of a layer window placed at `rect`.
fn layer_meta(
    rect: Rect,
    output: OutputId,
    placement: &Placement,
) -> (Rect, OutputId, SceneLayer, i32, ElementRole, bool) {
    let Placement::Layer {
        layer,
        raised,
        z,
        role,
        ..
    } = placement
    else {
        return (
            rect,
            output,
            SceneLayer::Desktop,
            0,
            ElementRole::Plain,
            false,
        );
    };
    let scene_layer = if *raised {
        SceneLayer::Raised
    } else {
        match layer {
            Layer::Background | Layer::Bottom => SceneLayer::Desktop,
            Layer::Top => SceneLayer::Panel,
            Layer::Overlay => SceneLayer::Overlay,
        }
    };
    (rect, output, scene_layer, z.unwrap_or(0), *role, false)
}

/// The edge an exclusive zone applies to: the explicit one, else the one
/// anchored edge (alone or with both perpendicular edges).
fn exclusive_edge_of(anchors: Anchors, explicit: Option<Anchors>) -> Option<Edge> {
    let single = |a: Anchors| match a.0 & Anchors::ALL.0 {
        x if x == Anchors::TOP.0 => Some(Edge::Top),
        x if x == Anchors::BOTTOM.0 => Some(Edge::Bottom),
        x if x == Anchors::LEFT.0 => Some(Edge::Left),
        x if x == Anchors::RIGHT.0 => Some(Edge::Right),
        _ => None,
    };
    if let Some(edge) = explicit.and_then(single) {
        return Some(edge);
    }
    let horizontal = Anchors::LEFT.0 | Anchors::RIGHT.0;
    let vertical = Anchors::TOP.0 | Anchors::BOTTOM.0;
    match anchors.0 & Anchors::ALL.0 {
        a if a == Anchors::TOP.0 | horizontal => Some(Edge::Top),
        a if a == Anchors::BOTTOM.0 | horizontal => Some(Edge::Bottom),
        a if a == Anchors::LEFT.0 | vertical => Some(Edge::Left),
        a if a == Anchors::RIGHT.0 | vertical => Some(Edge::Right),
        a => single(Anchors(a)),
    }
}

/// A layer-shell rectangle in `area` (wlroots' arrangement).
fn layer_rect(area: Rect, anchors: Anchors, size: Size, margins: Insets) -> Rect {
    let has = |a: Anchors| anchors.0 & a.0 != 0;
    let (left, right, top, bottom) = (
        has(Anchors::LEFT),
        has(Anchors::RIGHT),
        has(Anchors::TOP),
        has(Anchors::BOTTOM),
    );
    let span = |start: bool, end: bool, wanted: f32, length: f32, m0: f32, m1: f32| {
        let extent = if wanted > 0.0 {
            wanted
        } else if start && end {
            (length - m0 - m1).max(0.0)
        } else {
            0.0
        };
        let offset = match (start, end) {
            (true, false) => m0,
            (false, true) => length - extent - m1,
            (true, true) => m0 + ((length - m0 - m1) - extent) / 2.0,
            (false, false) => (length - extent) / 2.0,
        };
        (offset, extent)
    };
    let (x, width) = span(
        left,
        right,
        size.width,
        area.width,
        margins.left,
        margins.right,
    );
    let (y, height) = span(
        top,
        bottom,
        size.height,
        area.height,
        margins.top,
        margins.bottom,
    );
    Rect::new(area.x + x, area.y + y, width, height)
}

/// A popup's rectangle: the positioner's anchor point on the parent's
/// anchor rectangle, its gravity and offset, then slid (and flipped) into
/// `bounds` as its constraint adjustment allows.
fn popup_rect(parent: Rect, options: &crate::popup::PopupOptions, bounds: Rect) -> Rect {
    let anchor = Rect::new(
        parent.x + options.anchor_rect.x,
        parent.y + options.anchor_rect.y,
        options.anchor_rect.width,
        options.anchor_rect.height,
    );
    let size = Size::new(options.size.width.max(1.0), options.size.height.max(1.0));
    let place = |anchor_edge: PopupEdge, gravity: PopupEdge| {
        let (ax, ay) = edge_point(anchor, anchor_edge);
        let (gx, gy) = edge_factors(gravity);
        Rect::new(
            ax + gx * size.width + options.offset.x,
            ay + gy * size.height + options.offset.y,
            size.width,
            size.height,
        )
    };
    let mut rect = place(options.anchor, options.gravity);
    let adjust = options.constraint_adjustment.0;
    let outside_x = rect.x < bounds.x || rect.x + rect.width > bounds.x + bounds.width;
    let outside_y = rect.y < bounds.y || rect.y + rect.height > bounds.y + bounds.height;
    if outside_x && adjust & ConstraintAdjustment::FLIP_X.0 != 0 {
        let flipped = place(flip_x(options.anchor), flip_x(options.gravity));
        if flipped.x >= bounds.x && flipped.x + flipped.width <= bounds.x + bounds.width {
            rect.x = flipped.x;
        }
    }
    if outside_y && adjust & ConstraintAdjustment::FLIP_Y.0 != 0 {
        let flipped = place(flip_y(options.anchor), flip_y(options.gravity));
        if flipped.y >= bounds.y && flipped.y + flipped.height <= bounds.y + bounds.height {
            rect.y = flipped.y;
        }
    }
    if adjust & ConstraintAdjustment::SLIDE_X.0 != 0 {
        rect.x = rect
            .x
            .min(bounds.x + bounds.width - rect.width)
            .max(bounds.x);
    }
    if adjust & ConstraintAdjustment::SLIDE_Y.0 != 0 {
        rect.y = rect
            .y
            .min(bounds.y + bounds.height - rect.height)
            .max(bounds.y);
    }
    rect
}

/// The point of `rect` an anchor names.
fn edge_point(rect: Rect, edge: PopupEdge) -> (f32, f32) {
    let (cx, cy) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    let (r, b) = (rect.x + rect.width, rect.y + rect.height);
    match edge {
        PopupEdge::None => (cx, cy),
        PopupEdge::Top => (cx, rect.y),
        PopupEdge::Bottom => (cx, b),
        PopupEdge::Left => (rect.x, cy),
        PopupEdge::Right => (r, cy),
        PopupEdge::TopLeft => (rect.x, rect.y),
        PopupEdge::BottomLeft => (rect.x, b),
        PopupEdge::TopRight => (r, rect.y),
        PopupEdge::BottomRight => (r, b),
    }
}

/// Where the popup's top-left corner lies relative to the anchor point, in
/// units of its size, for a gravity.
fn edge_factors(gravity: PopupEdge) -> (f32, f32) {
    match gravity {
        PopupEdge::None => (-0.5, -0.5),
        PopupEdge::Top => (-0.5, -1.0),
        PopupEdge::Bottom => (-0.5, 0.0),
        PopupEdge::Left => (-1.0, -0.5),
        PopupEdge::Right => (0.0, -0.5),
        PopupEdge::TopLeft => (-1.0, -1.0),
        PopupEdge::BottomLeft => (-1.0, 0.0),
        PopupEdge::TopRight => (0.0, -1.0),
        PopupEdge::BottomRight => (0.0, 0.0),
    }
}

fn flip_x(edge: PopupEdge) -> PopupEdge {
    match edge {
        PopupEdge::Left => PopupEdge::Right,
        PopupEdge::Right => PopupEdge::Left,
        PopupEdge::TopLeft => PopupEdge::TopRight,
        PopupEdge::TopRight => PopupEdge::TopLeft,
        PopupEdge::BottomLeft => PopupEdge::BottomRight,
        PopupEdge::BottomRight => PopupEdge::BottomLeft,
        other => other,
    }
}

fn flip_y(edge: PopupEdge) -> PopupEdge {
    match edge {
        PopupEdge::Top => PopupEdge::Bottom,
        PopupEdge::Bottom => PopupEdge::Top,
        PopupEdge::TopLeft => PopupEdge::BottomLeft,
        PopupEdge::BottomLeft => PopupEdge::TopLeft,
        PopupEdge::TopRight => PopupEdge::BottomRight,
        PopupEdge::BottomRight => PopupEdge::TopRight,
        other => other,
    }
}

/// The lock role's screen output (input routing of lock windows).
pub(crate) fn lock_output(window: &Window) -> Option<OutputId> {
    window
        .typed_role::<LockRole>()
        .and_then(|role| role.screen().output_id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_rects_follow_anchors_and_margins() {
        let area = Rect::new(0.0, 0.0, 1000.0, 500.0);
        let margins = Insets {
            left: 10.0,
            top: 5.0,
            right: 20.0,
            bottom: 0.0,
        };
        // A bar across the top.
        let bar = layer_rect(
            area,
            Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
            Size::new(0.0, 40.0),
            margins,
        );
        assert_eq!(bar, Rect::new(10.0, 5.0, 970.0, 40.0));
        // Bottom-right corner.
        let corner = layer_rect(
            area,
            Anchors::BOTTOM | Anchors::RIGHT,
            Size::new(100.0, 50.0),
            margins,
        );
        assert_eq!(corner, Rect::new(880.0, 450.0, 100.0, 50.0));
        // Not anchored: centred.
        let centred = layer_rect(area, Anchors::NONE, Size::new(200.0, 100.0), margins);
        assert_eq!(centred, Rect::new(400.0, 200.0, 200.0, 100.0));
    }

    #[test]
    fn exclusive_edges_follow_the_anchors() {
        let horizontal = Anchors::LEFT | Anchors::RIGHT;
        assert_eq!(
            exclusive_edge_of(Anchors::TOP | horizontal, None),
            Some(Edge::Top)
        );
        assert_eq!(exclusive_edge_of(Anchors::BOTTOM, None), Some(Edge::Bottom));
        assert_eq!(exclusive_edge_of(Anchors::ALL, None), None);
        assert_eq!(
            exclusive_edge_of(Anchors::ALL, Some(Anchors::LEFT)),
            Some(Edge::Left)
        );
    }

    #[test]
    fn popups_slide_into_the_output() {
        let parent = Rect::new(900.0, 0.0, 100.0, 40.0);
        let options = crate::popup::PopupOptions {
            anchor_rect: Rect::new(0.0, 0.0, 100.0, 40.0),
            anchor: PopupEdge::BottomLeft,
            gravity: PopupEdge::BottomRight,
            size: Size::new(200.0, 100.0),
            ..crate::popup::PopupOptions::default()
        };
        let rect = popup_rect(parent, &options, Rect::new(0.0, 0.0, 1000.0, 500.0));
        assert_eq!(rect, Rect::new(800.0, 40.0, 200.0, 100.0));
    }

    #[test]
    fn the_snapshot_lists_layers_and_visibility() {
        use std::any::Any;
        use std::cell::RefCell;

        use hypertk_fake_host::{FakeHost, FakeHostOptions, OutputSpec};
        use hyperwm_embed::Event;

        use crate::embedded::{EmbeddedContext, EmbeddedOptions, shell_factory};
        use crate::layer_window::LayerWindowOptions;
        use crate::{App, AppOptions};

        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let mut host_options = FakeHostOptions::with_outputs(vec![
            OutputSpec::new("HEADLESS-1", 800, 600),
            OutputSpec::new("HEADLESS-2", 1000, 500),
        ]);
        host_options.degraded = true;
        let host = FakeHost::new(host_options);
        let app = AppOptions {
            app_id: "embedded-test".into(),
            disable_accessibility: true,
            ..AppOptions::default()
        };
        type Kept = (Vec<LayerWindow>, Option<EmbeddedContext>);
        let kept: Rc<RefCell<Kept>> = Rc::default();
        let keep = kept.clone();
        host.start_shell(shell_factory(
            EmbeddedOptions::new("embedded-test", app),
            Rc::new(move |app: &App, context: &EmbeddedContext| {
                let bar = LayerWindowOptions {
                    layer: Layer::Top,
                    anchors: Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                    size: Size::new(0.0, 40.0),
                    exclusive_zone: 40,
                    keyboard: KeyboardInteractivity::OnDemand,
                    namespace: "test:bar".into(),
                    ..LayerWindowOptions::default()
                };
                let wallpaper = LayerWindowOptions {
                    layer: Layer::Background,
                    anchors: Anchors::ALL,
                    namespace: "test:wallpaper".into(),
                    output: Some("HEADLESS-2".into()),
                    ..LayerWindowOptions::default()
                };
                let shade = LayerWindowOptions {
                    layer: Layer::Overlay,
                    anchors: Anchors::TOP,
                    size: Size::new(300.0, 100.0),
                    namespace: "test:shade".into(),
                    ..LayerWindowOptions::default()
                };
                let mut keep = keep.borrow_mut();
                for options in [bar, wallpaper, shade] {
                    keep.0.push(LayerWindow::new(app, options)?);
                }
                keep.1 = Some(context.clone());
                Ok(Box::new(()) as Box<dyn Any>)
            }),
        ));
        let context = kept.borrow().1.clone().expect("started");
        let summary = |elements: &[crate::embedded::ElementSnapshot]| {
            elements
                .iter()
                .map(|e| (e.output.clone(), e.name.clone(), e.layer, e.visible, e.z))
                .collect::<Vec<_>>()
        };
        let elements = context.elements();
        assert_eq!(
            summary(&elements),
            vec![
                (
                    "HEADLESS-1".into(),
                    "test:bar".into(),
                    SceneLayer::Panel,
                    true,
                    0
                ),
                (
                    "HEADLESS-1".into(),
                    "test:shade".into(),
                    SceneLayer::Overlay,
                    true,
                    0
                ),
                (
                    "HEADLESS-2".into(),
                    "test:wallpaper".into(),
                    SceneLayer::Desktop,
                    true,
                    0
                ),
            ],
            "{elements:#?}"
        );
        assert_eq!(elements[0].rect, Rect::new(0.0, 0.0, 800.0, 40.0));
        assert_eq!(elements[0].keyboard, KeyboardInteractivity::OnDemand);
        // Under the bar's exclusive zone.
        assert_eq!(elements[1].rect, Rect::new(250.0, 40.0, 300.0, 100.0));
        assert_eq!(elements[2].rect, Rect::new(0.0, 0.0, 1000.0, 500.0));
        assert!(elements.iter().all(|e| !e.lock_screen));
        // The committed scene is what the snapshot reports.
        assert_eq!(host.scene(OutputId(1)).len(), 2);
        // Hidden, the shade stays in the snapshot at its place, not shown.
        kept.borrow().0[2].visible().set(false);
        host.push_event(Event::Submap(String::new()));
        assert_eq!(host.scene(OutputId(1)).len(), 1);
        let elements = context.elements();
        let shade = elements
            .iter()
            .find(|e| e.name == "test:shade")
            .expect("the hidden shade");
        assert!(!shade.visible);
        assert_eq!(shade.layer, SceneLayer::Overlay);
        assert_eq!(shade.rect, Rect::new(250.0, 40.0, 300.0, 100.0));
        assert!(
            elements
                .iter()
                .filter(|e| e.name != "test:shade")
                .all(|e| e.visible)
        );
        host.stop_shell();
        assert!(context.elements().is_empty());
    }
}
