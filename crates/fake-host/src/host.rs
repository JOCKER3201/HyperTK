//! HyperTK, no upstream counterpart: the fake host's `hyperwm_embed::Host`
//! (docs/EMBEDDED.md, section 4.1). Semantics and errors follow HyperWM's
//! `crates/compositor/src/embed/host.rs`; the parts HyperWM answers
//! `NotSupported` today answer the same in degraded mode.

use std::io::Write as _;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

use hyperwm_embed::clipboard::{SelectionInfo, SelectionKind, SelectionSource};
use hyperwm_embed::color::{Ctm, GammaRamp};
use hyperwm_embed::effects::WindowTransform;
use hyperwm_embed::event_loop::{FdCallback, FdInterest, TimerCallback};
use hyperwm_embed::geometry::{Edges, Point};
use hyperwm_embed::idle::{IdleState, IdleTimeoutOptions, Inhibitor, InhibitorKind};
use hyperwm_embed::input::{CursorShape, GrabKind};
use hyperwm_embed::keyboard::KeyboardState;
use hyperwm_embed::layer::LayerInfo;
use hyperwm_embed::lock::{LockOwner, LockState};
use hyperwm_embed::output::OutputInfo;
use hyperwm_embed::overview::{OutputStyle, ShellTheme};
use hyperwm_embed::render::{VulkanDevice, WindowTexture};
use hyperwm_embed::scene::{SceneCommit, SceneLayer};
use hyperwm_embed::tablet::TabletModeState;
use hyperwm_embed::text_input::{Preedit, TextInputState};
use hyperwm_embed::window::WindowInfo;
use hyperwm_embed::workspace::WorkspaceInfo;
use hyperwm_embed::{
    DispatchOutcome, DispatchResult, DispatcherFn, EffectId, ElementId, Event, FdWatchId, GrabId,
    Host, HostError, HostInfo, IdleTimeoutId, InhibitorId, OutputId, Snapshot, TimerId, WindowId,
};

use crate::event_loop::{Timer, Watch};
use crate::{FakeHost, IdleTimeout, Inner, ShellHost, host_info};

/// A host with nothing behind it: the trait's default answers, for calls
/// through a handle whose fake host is gone.
struct Gone;

impl Host for Gone {}

fn no_shell() -> HostError {
    HostError::Failed("no shell is embedded".into())
}

fn no_text_field() -> HostError {
    HostError::Failed("no text field has the focus".into())
}

impl Inner {
    fn check_output(&self, output: OutputId) -> Result<(), HostError> {
        if self.state.borrow().output(output).is_some() {
            Ok(())
        } else {
            Err(HostError::NoSuchOutput(output))
        }
    }

    fn check_window(&self, window: WindowId) -> Result<(), HostError> {
        if self
            .state
            .borrow()
            .model
            .windows
            .iter()
            .any(|w| w.id == window)
        {
            Ok(())
        } else {
            Err(HostError::NoSuchWindow(window))
        }
    }

    /// The lock rules of focus and grabs: a client's lock refuses, and so
    /// does the shell's lock for an element outside the lock screen.
    fn check_element_input(&self, element: ElementId) -> Result<(), HostError> {
        let st = self.state.borrow();
        let Some(e) = st.element(element) else {
            return Err(HostError::NoSuchElement(element));
        };
        let client_lock = matches!(
            st.lock,
            LockState::Locked {
                owner: LockOwner::Client { .. },
                ..
            }
        );
        if client_lock || (st.lock.is_locked() && !e.lock_screen) {
            return Err(HostError::Locked);
        }
        Ok(())
    }

    fn degraded(&self, what: &'static str) -> Result<(), HostError> {
        if self.options.degraded {
            Err(HostError::NotSupported(what))
        } else {
            Ok(())
        }
    }

    fn set_tablet(&self, f: impl FnOnce(&mut TabletModeState)) {
        let (old, new) = {
            let mut st = self.state.borrow_mut();
            let old = st.model.tablet;
            f(&mut st.model.tablet);
            (old, st.model.tablet)
        };
        if old != new {
            self.forward(Event::TabletModeChanged(new));
        }
    }

    /// Removes the shell's sources of `kind` (cancelled) and the client's.
    fn clear_selection(&self, kind: SelectionKind) {
        let removed = {
            let mut st = self.state.borrow_mut();
            st.model.client_selections.retain(|s| s.kind != kind);
            let (removed, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut st.parts.selections)
                .into_iter()
                .partition(|(k, _, _)| *k == kind);
            st.parts.selections = rest;
            removed
        };
        for (_, source, _) in removed {
            self.call_shell_code(move || source.cancelled());
        }
    }
}

impl Host for Inner {
    fn info(&self) -> HostInfo {
        self.record("info", String::new());
        host_info()
    }

    fn snapshot(&self) -> Snapshot {
        self.record("snapshot", String::new());
        self.build_snapshot()
    }

    // ----------------------------------------------------------------- //
    // Dispatchers

    fn dispatch(&self, dispatcher: &str, argument: &str) -> DispatchResult {
        self.record("dispatch", format!("{dispatcher:?}, {argument:?}"));
        let handler = self
            .state
            .borrow()
            .parts
            .dispatchers
            .get(dispatcher)
            .cloned();
        if let Some(handler) = handler {
            let argument = argument.to_string();
            return self
                .call_shell_code(move || handler(&argument))
                .unwrap_or_else(|| Err("the shell's dispatcher panicked".into()));
        }
        let mut st = self.state.borrow_mut();
        if st.builtins.contains(dispatcher) {
            st.dispatched
                .push((dispatcher.to_string(), argument.to_string()));
            return Ok(DispatchOutcome::new());
        }
        Err(format!(
            "Invalid dispatcher, requested \"{dispatcher}\" does not exist"
        ))
    }

    fn register_dispatcher(&self, name: &str, handler: DispatcherFn) -> Result<(), HostError> {
        self.record("register_dispatcher", format!("{name:?}, <dispatcher>"));
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(HostError::InvalidArgument(format!(
                "dispatcher name {name:?} is empty or contains whitespace"
            )));
        }
        let mut st = self.state.borrow_mut();
        if st.builtins.contains(name) || st.parts.dispatchers.contains_key(name) {
            return Err(HostError::DispatcherExists(name.to_string()));
        }
        st.parts.dispatchers.insert(name.to_string(), handler);
        Ok(())
    }

    fn unregister_dispatcher(&self, name: &str) -> Result<(), HostError> {
        self.record("unregister_dispatcher", format!("{name:?}"));
        let removed = self.state.borrow_mut().parts.dispatchers.remove(name);
        match removed {
            Some(handler) => {
                // Its `Drop` is shell code.
                self.run_isolated(move || drop(handler));
                Ok(())
            }
            None => Err(HostError::NoSuchDispatcher(name.to_string())),
        }
    }

    fn exec(&self, command: &str) -> Result<i32, HostError> {
        self.record("exec", format!("{command:?}"));
        let mut st = self.state.borrow_mut();
        st.executed.push(command.to_string());
        Ok(10_000 + st.executed.len() as i32)
    }

    // ----------------------------------------------------------------- //
    // Outputs

    fn outputs(&self) -> Vec<OutputInfo> {
        self.record("outputs", String::new());
        self.state.borrow().model.outputs.clone()
    }

    fn output(&self, output: OutputId) -> Option<OutputInfo> {
        self.record("output", format!("{output:?}"));
        self.state.borrow().output(output).cloned()
    }

    fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError> {
        self.record("set_reserved_area", format!("{output:?}, {edges:?}"));
        if edges.top < 0 || edges.right < 0 || edges.bottom < 0 || edges.left < 0 {
            return Err(HostError::InvalidArgument(format!(
                "a reserved area cannot be negative ({edges:?})"
            )));
        }
        let changed = {
            let mut st = self.state.borrow_mut();
            let Some(o) = st.model.outputs.iter_mut().find(|o| o.id == output) else {
                return Err(HostError::NoSuchOutput(output));
            };
            let changed = o.shell_reserved != edges;
            o.shell_reserved = edges;
            changed.then(|| o.clone())
        };
        if let Some(info) = changed {
            self.forward(Event::OutputChanged(info));
        }
        Ok(())
    }

    fn set_gamma(&self, output: OutputId, ramp: Option<GammaRamp>) -> Result<(), HostError> {
        self.record("set_gamma", format!("{output:?}, {ramp:?}"));
        let mut st = self.state.borrow_mut();
        let Some(o) = st.output(output) else {
            return Err(HostError::NoSuchOutput(output));
        };
        let size = o.gamma_size as usize;
        if size == 0 {
            return Err(HostError::NotSupported("set_gamma"));
        }
        match ramp {
            Some(ramp) => {
                if ramp.red.len() != size || ramp.green.len() != size || ramp.blue.len() != size {
                    return Err(HostError::InvalidArgument(format!(
                        "a gamma ramp of output {} has {size} entries per channel",
                        output.0
                    )));
                }
                st.parts.gamma.insert(output, ramp);
            }
            None => {
                st.parts.gamma.remove(&output);
            }
        }
        Ok(())
    }

    fn set_ctm(&self, output: OutputId, ctm: Option<Ctm>) -> Result<(), HostError> {
        self.record("set_ctm", format!("{output:?}, {ctm:?}"));
        let mut st = self.state.borrow_mut();
        if st.output(output).is_none() {
            return Err(HostError::NoSuchOutput(output));
        }
        if let Some(Ctm(m)) = ctm
            && m.iter().any(|el| !(el.is_finite() && *el as f32 >= 0.0))
        {
            return Err(HostError::InvalidArgument(
                "a matrix component was invalid".into(),
            ));
        }
        match ctm {
            Some(ctm) => st.parts.ctm.insert(output, ctm),
            None => st.parts.ctm.remove(&output),
        };
        Ok(())
    }

    fn set_output_power(&self, output: OutputId, on: bool) -> Result<(), HostError> {
        self.record("set_output_power", format!("{output:?}, {on:?}"));
        let changed = {
            let mut st = self.state.borrow_mut();
            let Some(o) = st.model.outputs.iter_mut().find(|o| o.id == output) else {
                return Err(HostError::NoSuchOutput(output));
            };
            let changed = o.power_on != on;
            o.power_on = on;
            changed.then(|| o.clone())
        };
        if let Some(info) = changed {
            self.forward(Event::OutputChanged(info));
        }
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // Rendering and the scene

    fn vulkan_device(&self) -> Option<VulkanDevice> {
        self.record("vulkan_device", String::new());
        if self.options.degraded || self.ensure_gpu().is_err() {
            return None;
        }
        self.gpu.borrow().as_ref().map(|gpu| gpu.vulkan_device())
    }

    fn schedule_frame(&self, output: OutputId) -> Result<(), HostError> {
        self.record("schedule_frame", format!("{output:?}"));
        self.degraded("schedule_frame")?;
        self.check_output(output)?;
        self.state
            .borrow_mut()
            .frames
            .entry(output)
            .or_default()
            .pending = true;
        Ok(())
    }

    fn commit_scene(&self, commit: SceneCommit) -> Result<(), HostError> {
        self.record("commit_scene", format!("{commit:?}"));
        if !self.embedded() {
            return Err(no_shell());
        }
        self.apply_commit(commit)
    }

    // ----------------------------------------------------------------- //
    // The overview

    fn set_output_style(
        &self,
        output: OutputId,
        style: Option<OutputStyle>,
    ) -> Result<(), HostError> {
        self.record("set_output_style", format!("{output:?}, {style:?}"));
        if let Some(style) = &style
            && (!style.px_per_dp.is_finite()
                || style.px_per_dp <= 0.0
                || !style.frame_radius.is_finite()
                || style.frame_radius < 0.0)
        {
            return Err(HostError::InvalidArgument(format!(
                "an output style needs a finite density above zero and a finite radius not below zero ({style:?})"
            )));
        }
        self.check_output(output)?;
        if !self.embedded() {
            return Err(no_shell());
        }
        let mut st = self.state.borrow_mut();
        match style {
            Some(style) => st.parts.output_styles.insert(output, style),
            None => st.parts.output_styles.remove(&output),
        };
        Ok(())
    }

    fn set_shell_overlay(&self, output: OutputId, open: bool) -> Result<(), HostError> {
        self.record("set_shell_overlay", format!("{output:?}, {open:?}"));
        self.check_output(output)?;
        if !self.embedded() {
            return Err(no_shell());
        }
        let mut st = self.state.borrow_mut();
        if open {
            st.parts.overlays.insert(output);
        } else {
            st.parts.overlays.remove(&output);
        }
        Ok(())
    }

    fn set_shell_theme(&self, theme: ShellTheme) -> Result<(), HostError> {
        self.record("set_shell_theme", format!("{theme:?}"));
        if self.options.without_shell_theme {
            return Err(HostError::NotSupported("set_shell_theme"));
        }
        if !self.embedded() {
            return Err(no_shell());
        }
        let mut st = self.state.borrow_mut();
        // Like HyperWM: the same theme again changes nothing.
        if st.parts.shell_theme.as_ref() != Some(&theme) {
            st.shell_themes.push(theme.clone());
            st.parts.shell_theme = Some(theme);
        }
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // Windows, workspaces, layers

    fn windows(&self) -> Vec<WindowInfo> {
        self.record("windows", String::new());
        self.state.borrow().model.windows.clone()
    }

    fn window(&self, window: WindowId) -> Option<WindowInfo> {
        self.record("window", format!("{window:?}"));
        self.state
            .borrow()
            .model
            .windows
            .iter()
            .find(|w| w.id == window)
            .cloned()
    }

    fn workspaces(&self) -> Vec<WorkspaceInfo> {
        self.record("workspaces", String::new());
        self.state.borrow().model.workspaces.clone()
    }

    fn layers(&self) -> Vec<LayerInfo> {
        self.record("layers", String::new());
        self.state.borrow().model.layers.clone()
    }

    fn window_texture(&self, window: WindowId) -> Option<WindowTexture> {
        // The fake host has no client buffers.
        self.record("window_texture", format!("{window:?}"));
        None
    }

    fn watch_window_texture(&self, window: WindowId, watch: bool) -> Result<(), HostError> {
        self.record("watch_window_texture", format!("{window:?}, {watch:?}"));
        self.degraded("watch_window_texture")?;
        self.check_window(window)?;
        let mut st = self.state.borrow_mut();
        if watch {
            st.parts.watched_textures.insert(window);
        } else {
            st.parts.watched_textures.remove(&window);
        }
        Ok(())
    }

    fn set_window_transform(
        &self,
        window: WindowId,
        transform: Option<WindowTransform>,
    ) -> Result<(), HostError> {
        self.record("set_window_transform", format!("{window:?}, {transform:?}"));
        self.degraded("set_window_transform")?;
        self.check_window(window)?;
        let mut st = self.state.borrow_mut();
        match transform {
            Some(t) => st.parts.transforms.insert(window, t),
            None => st.parts.transforms.remove(&window),
        };
        Ok(())
    }

    fn finish_effect(&self, effect: EffectId) -> Result<(), HostError> {
        self.record("finish_effect", format!("{effect:?}"));
        self.degraded("finish_effect")?;
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // Input

    fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError> {
        self.record("set_keyboard_focus", format!("{element:?}"));
        if !self.embedded() {
            return Err(no_shell());
        }
        if let Some(element) = element {
            self.check_element_input(element)?;
        }
        self.state.borrow_mut().parts.keyboard_focus = element;
        Ok(())
    }

    fn input_layer_at(&self, position: Point) -> Option<SceneLayer> {
        // `FakeHost::set_input_layer` sets one answer for every position; not
        // recorded, as the shell asks on every pointer event.
        let _ = position;
        self.state.borrow().input_layer
    }

    fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError> {
        self.record("set_cursor_shape", format!("{shape:?}"));
        if !self.embedded() {
            return Err(no_shell());
        }
        self.state.borrow_mut().parts.cursor_shape = shape;
        Ok(())
    }

    fn grab_input(&self, element: ElementId, kind: GrabKind) -> Result<GrabId, HostError> {
        self.record("grab_input", format!("{element:?}, {kind:?}"));
        if !self.embedded() {
            return Err(no_shell());
        }
        self.check_element_input(element)?;
        match kind {
            GrabKind::Popup => {
                let mut st = self.state.borrow_mut();
                let grab = GrabId(st.next_id());
                st.parts.grabs.push((grab, element));
                Ok(grab)
            }
            _ => Err(HostError::InvalidArgument(format!(
                "unknown grab kind {kind:?}"
            ))),
        }
    }

    fn release_grab(&self, grab: GrabId) -> Result<(), HostError> {
        self.record("release_grab", format!("{grab:?}"));
        let mut st = self.state.borrow_mut();
        let before = st.parts.grabs.len();
        st.parts.grabs.retain(|(g, _)| *g != grab);
        if st.parts.grabs.len() != before {
            Ok(())
        } else {
            Err(HostError::InvalidArgument(format!("no grab {}", grab.0)))
        }
    }

    fn keyboard(&self) -> Option<KeyboardState> {
        self.record("keyboard", String::new());
        self.state.borrow().model.keyboard.clone()
    }

    fn cursor_position(&self) -> Point {
        self.record("cursor_position", String::new());
        self.state.borrow().model.cursor
    }

    fn warp_cursor(&self, position: Point) -> Result<(), HostError> {
        self.record("warp_cursor", format!("{position:?}"));
        self.state.borrow_mut().model.cursor = position;
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // Text input

    fn text_input(&self) -> Option<TextInputState> {
        self.record("text_input", String::new());
        self.state.borrow().model.text_input.clone()
    }

    fn text_input_commit(&self, text: &str) -> Result<(), HostError> {
        self.record("text_input_commit", format!("{text:?}"));
        if self.state.borrow().model.text_input.is_some() {
            Ok(())
        } else {
            Err(no_text_field())
        }
    }

    fn text_input_preedit(&self, preedit: Option<Preedit>) -> Result<(), HostError> {
        self.record("text_input_preedit", format!("{preedit:?}"));
        if self.state.borrow().model.text_input.is_some() {
            Ok(())
        } else {
            Err(no_text_field())
        }
    }

    fn text_input_delete_surrounding(&self, before: u32, after: u32) -> Result<(), HostError> {
        self.record(
            "text_input_delete_surrounding",
            format!("{before:?}, {after:?}"),
        );
        if self.state.borrow().model.text_input.is_some() {
            Ok(())
        } else {
            Err(no_text_field())
        }
    }

    // ----------------------------------------------------------------- //
    // Selections

    fn selection(&self, kind: SelectionKind) -> Option<SelectionInfo> {
        self.record("selection", format!("{kind:?}"));
        self.state.borrow().selection(kind)
    }

    fn read_selection(
        &self,
        kind: SelectionKind,
        mime_type: &str,
        fd: OwnedFd,
    ) -> Result<(), HostError> {
        // The descriptor's number differs from run to run: not recorded.
        self.record("read_selection", format!("{kind:?}, {mime_type:?}, <fd>"));
        let (shell, client) = {
            let st = self.state.borrow();
            let shell = st
                .parts
                .selections
                .iter()
                .find(|(k, _, _)| *k == kind)
                .map(|(_, source, mimes)| (source.clone(), mimes.clone()));
            let client = st
                .model
                .client_selections
                .iter()
                .find(|s| s.kind == kind)
                .map(|s| s.data.clone());
            (shell, client)
        };
        if let Some((source, mimes)) = shell {
            if !mimes.iter().any(|m| m == mime_type) {
                return Err(HostError::Failed(format!(
                    "the selection does not offer {mime_type}"
                )));
            }
            let mime = mime_type.to_string();
            return self
                .call_shell_code(move || source.send(&mime, fd))
                .ok_or_else(|| HostError::Failed("the shell's selection source panicked".into()));
        }
        let Some(data) = client else {
            return Err(HostError::Failed("no selection".into()));
        };
        let Some((_, bytes)) = data.iter().find(|(m, _)| m == mime_type) else {
            return Err(HostError::Failed(format!(
                "the selection does not offer {mime_type}"
            )));
        };
        std::fs::File::from(fd)
            .write_all(bytes)
            .map_err(|e| HostError::Failed(format!("writing the selection failed: {e}")))
    }

    fn set_selection(
        &self,
        kind: SelectionKind,
        source: Option<Rc<dyn SelectionSource>>,
    ) -> Result<(), HostError> {
        self.record(
            "set_selection",
            format!(
                "{kind:?}, {}",
                if source.is_some() {
                    "Some(<source>)"
                } else {
                    "None"
                }
            ),
        );
        if !self.embedded() {
            return Err(no_shell());
        }
        // The types are asked before the old selection goes: a source whose
        // `mime_types` panics is not registered (the panic restarts the
        // shell, and a dead shell's source must not reach the next one).
        let mimes = match &source {
            Some(source) => {
                let s = source.clone();
                match self.call_shell_code(move || s.mime_types()) {
                    Some(mimes) => Some(mimes),
                    None => {
                        return Err(HostError::Failed(
                            "the selection source's mime_types panicked".into(),
                        ));
                    }
                }
            }
            None => None,
        };
        self.clear_selection(kind);
        if let (Some(source), Some(mimes)) = (source, mimes) {
            self.state
                .borrow_mut()
                .parts
                .selections
                .push((kind, source, mimes));
        }
        self.forward(Event::SelectionChanged(kind));
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // Idle

    fn add_idle_timeout(&self, options: IdleTimeoutOptions) -> Result<IdleTimeoutId, HostError> {
        self.record("add_idle_timeout", format!("{options:?}"));
        if options.timeout.is_zero() {
            return Err(HostError::InvalidArgument(
                "an idle timeout cannot be zero".into(),
            ));
        }
        if !self.embedded() {
            return Err(HostError::Failed("no shell or no event loop".into()));
        }
        let mut st = self.state.borrow_mut();
        let id = IdleTimeoutId(st.next_id());
        st.parts.idle_timeouts.insert(
            id,
            IdleTimeout {
                options,
                idle: false,
            },
        );
        Ok(id)
    }

    fn remove_idle_timeout(&self, timeout: IdleTimeoutId) -> Result<(), HostError> {
        self.record("remove_idle_timeout", format!("{timeout:?}"));
        if self
            .state
            .borrow_mut()
            .parts
            .idle_timeouts
            .remove(&timeout)
            .is_some()
        {
            Ok(())
        } else {
            Err(HostError::InvalidArgument(format!(
                "no idle timeout {}",
                timeout.0
            )))
        }
    }

    fn inhibit_idle(&self, reason: &str) -> Result<InhibitorId, HostError> {
        self.record("inhibit_idle", format!("{reason:?}"));
        if !self.embedded() {
            return Err(no_shell());
        }
        let (id, state) = {
            let mut st = self.state.borrow_mut();
            let id = InhibitorId(st.next_id());
            st.parts.inhibitors.push(Inhibitor::new(
                id,
                InhibitorKind::Shell {
                    reason: reason.to_string(),
                },
            ));
            (id, st.idle_state())
        };
        self.forward(Event::IdleChanged(state));
        Ok(id)
    }

    fn uninhibit_idle(&self, inhibitor: InhibitorId) -> Result<(), HostError> {
        self.record("uninhibit_idle", format!("{inhibitor:?}"));
        let state = {
            let mut st = self.state.borrow_mut();
            let before = st.parts.inhibitors.len();
            st.parts.inhibitors.retain(|i| i.id != inhibitor);
            if st.parts.inhibitors.len() == before {
                return Err(HostError::InvalidArgument(format!(
                    "no inhibitor 0x{:x} of the shell",
                    inhibitor.0
                )));
            }
            st.idle_state()
        };
        self.forward(Event::IdleChanged(state));
        Ok(())
    }

    fn idle_state(&self) -> IdleState {
        self.record("idle_state", String::new());
        self.state.borrow().idle_state()
    }

    fn notify_activity(&self) -> Result<(), HostError> {
        self.record("notify_activity", String::new());
        self.activity();
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // The session lock

    fn lock(&self) -> Result<(), HostError> {
        self.record("lock", String::new());
        if !self.embedded() {
            return Err(no_shell());
        }
        let current = self.state.borrow().lock;
        match current {
            LockState::Locked {
                owner: LockOwner::Client { .. },
                ..
            } => Err(HostError::Failed("a client holds the session lock".into())),
            _ => {
                self.set_lock(LockState::Locked {
                    owner: LockOwner::Shell,
                    owner_gone: false,
                });
                Ok(())
            }
        }
    }

    fn unlock(&self) -> Result<(), HostError> {
        self.record("unlock", String::new());
        if !self.embedded() {
            return Err(no_shell());
        }
        let current = self.state.borrow().lock;
        match current {
            LockState::Locked {
                owner: LockOwner::Shell,
                ..
            } => {
                self.set_lock(LockState::Unlocked);
                Ok(())
            }
            LockState::Locked { .. } => Err(HostError::Failed(
                "the session lock is held by a client, not by the shell".into(),
            )),
            _ => Ok(()),
        }
    }

    fn lock_state(&self) -> LockState {
        self.record("lock_state", String::new());
        self.state.borrow().lock
    }

    // ----------------------------------------------------------------- //
    // Tablet mode

    fn tablet_mode(&self) -> TabletModeState {
        self.record("tablet_mode", String::new());
        self.state.borrow().model.tablet
    }

    fn set_rotation_lock(&self, locked: bool) -> Result<(), HostError> {
        self.record("set_rotation_lock", format!("{locked:?}"));
        self.set_tablet(|t| t.rotation_lock = locked);
        Ok(())
    }

    // ----------------------------------------------------------------- //
    // The event loop (contract 1.5)

    fn watch_fd(
        &self,
        fd: BorrowedFd<'_>,
        interest: FdInterest,
        callback: FdCallback,
    ) -> Result<FdWatchId, HostError> {
        // The descriptor's number differs from run to run: the record names
        // its kind instead (`<socket>`, `<pipe>`, `<file>`, ...).
        let kind = fd_kind(fd);
        self.record("watch_fd", format!("<{kind}>, {interest:?}, <callback>"));
        self.degraded("watch_fd")?;
        // A negative or closed descriptor would report ERROR on every poll.
        if fd.as_raw_fd() < 0 || kind == "invalid" {
            return Err(HostError::InvalidArgument(format!(
                "not an open descriptor ({})",
                fd.as_raw_fd()
            )));
        }
        let mut st = self.state.borrow_mut();
        let id = st.next_id();
        st.parts.event_loop.watches.insert(
            id,
            Watch {
                fd: fd.as_raw_fd(),
                interest,
                callback,
            },
        );
        Ok(FdWatchId(id))
    }

    fn update_fd_watch(&self, watch: FdWatchId, interest: FdInterest) -> Result<(), HostError> {
        self.record("update_fd_watch", format!("{watch:?}, {interest:?}"));
        self.degraded("update_fd_watch")?;
        let mut st = self.state.borrow_mut();
        match st.parts.event_loop.watches.get_mut(&watch.0) {
            Some(w) => {
                w.interest = interest;
                Ok(())
            }
            None => Err(HostError::InvalidArgument(format!(
                "no fd watch {}",
                watch.0
            ))),
        }
    }

    fn unwatch_fd(&self, watch: FdWatchId) -> Result<(), HostError> {
        self.record("unwatch_fd", format!("{watch:?}"));
        self.degraded("unwatch_fd")?;
        let removed = self
            .state
            .borrow_mut()
            .parts
            .event_loop
            .watches
            .remove(&watch.0);
        match removed {
            Some(w) => {
                self.run_isolated(move || drop(w));
                Ok(())
            }
            None => Err(HostError::InvalidArgument(format!(
                "no fd watch {}",
                watch.0
            ))),
        }
    }

    fn add_timer(&self, deadline: Duration, callback: TimerCallback) -> Result<TimerId, HostError> {
        self.record("add_timer", format!("{deadline:?}, <callback>"));
        self.degraded("add_timer")?;
        let mut st = self.state.borrow_mut();
        let id = st.next_id();
        st.parts
            .event_loop
            .timers
            .insert(id, Timer { deadline, callback });
        Ok(TimerId(id))
    }

    fn remove_timer(&self, timer: TimerId) -> Result<(), HostError> {
        self.record("remove_timer", format!("{timer:?}"));
        self.degraded("remove_timer")?;
        let removed = self
            .state
            .borrow_mut()
            .parts
            .event_loop
            .timers
            .remove(&timer.0);
        match removed {
            Some(t) => {
                self.run_isolated(move || drop(t));
                Ok(())
            }
            None => Err(HostError::InvalidArgument(format!("no timer {}", timer.0))),
        }
    }
}

/// Implements `Host` for a handle by forwarding every method to its
/// [`Inner`] (or to [`Gone`] when the fake host is gone).
macro_rules! forward_host {
    ($ty:ty) => {
        forward_host!(@impl $ty;
            fn info(&self) -> HostInfo;
            fn snapshot(&self) -> Snapshot;
            fn dispatch(&self, dispatcher: &str, argument: &str) -> DispatchResult;
            fn register_dispatcher(&self, name: &str, handler: DispatcherFn) -> Result<(), HostError>;
            fn unregister_dispatcher(&self, name: &str) -> Result<(), HostError>;
            fn exec(&self, command: &str) -> Result<i32, HostError>;
            fn outputs(&self) -> Vec<OutputInfo>;
            fn output(&self, output: OutputId) -> Option<OutputInfo>;
            fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError>;
            fn set_gamma(&self, output: OutputId, ramp: Option<GammaRamp>) -> Result<(), HostError>;
            fn set_ctm(&self, output: OutputId, ctm: Option<Ctm>) -> Result<(), HostError>;
            fn set_output_power(&self, output: OutputId, on: bool) -> Result<(), HostError>;
            fn vulkan_device(&self) -> Option<VulkanDevice>;
            fn schedule_frame(&self, output: OutputId) -> Result<(), HostError>;
            fn commit_scene(&self, commit: SceneCommit) -> Result<(), HostError>;
            fn set_output_style(&self, output: OutputId, style: Option<OutputStyle>) -> Result<(), HostError>;
            fn set_shell_overlay(&self, output: OutputId, open: bool) -> Result<(), HostError>;
            fn set_shell_theme(&self, theme: ShellTheme) -> Result<(), HostError>;
            fn windows(&self) -> Vec<WindowInfo>;
            fn window(&self, window: WindowId) -> Option<WindowInfo>;
            fn workspaces(&self) -> Vec<WorkspaceInfo>;
            fn layers(&self) -> Vec<LayerInfo>;
            fn window_texture(&self, window: WindowId) -> Option<WindowTexture>;
            fn watch_window_texture(&self, window: WindowId, watch: bool) -> Result<(), HostError>;
            fn set_window_transform(&self, window: WindowId, transform: Option<WindowTransform>) -> Result<(), HostError>;
            fn finish_effect(&self, effect: EffectId) -> Result<(), HostError>;
            fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError>;
            fn input_layer_at(&self, position: Point) -> Option<SceneLayer>;
            fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError>;
            fn grab_input(&self, element: ElementId, kind: GrabKind) -> Result<GrabId, HostError>;
            fn release_grab(&self, grab: GrabId) -> Result<(), HostError>;
            fn keyboard(&self) -> Option<KeyboardState>;
            fn cursor_position(&self) -> Point;
            fn warp_cursor(&self, position: Point) -> Result<(), HostError>;
            fn text_input(&self) -> Option<TextInputState>;
            fn text_input_commit(&self, text: &str) -> Result<(), HostError>;
            fn text_input_preedit(&self, preedit: Option<Preedit>) -> Result<(), HostError>;
            fn text_input_delete_surrounding(&self, before: u32, after: u32) -> Result<(), HostError>;
            fn selection(&self, kind: SelectionKind) -> Option<SelectionInfo>;
            fn read_selection(&self, kind: SelectionKind, mime_type: &str, fd: OwnedFd) -> Result<(), HostError>;
            fn set_selection(&self, kind: SelectionKind, source: Option<Rc<dyn SelectionSource>>) -> Result<(), HostError>;
            fn add_idle_timeout(&self, options: IdleTimeoutOptions) -> Result<IdleTimeoutId, HostError>;
            fn remove_idle_timeout(&self, timeout: IdleTimeoutId) -> Result<(), HostError>;
            fn inhibit_idle(&self, reason: &str) -> Result<InhibitorId, HostError>;
            fn uninhibit_idle(&self, inhibitor: InhibitorId) -> Result<(), HostError>;
            fn idle_state(&self) -> IdleState;
            fn notify_activity(&self) -> Result<(), HostError>;
            fn lock(&self) -> Result<(), HostError>;
            fn unlock(&self) -> Result<(), HostError>;
            fn lock_state(&self) -> LockState;
            fn tablet_mode(&self) -> TabletModeState;
            fn set_rotation_lock(&self, locked: bool) -> Result<(), HostError>;
            fn watch_fd(&self, fd: BorrowedFd<'_>, interest: FdInterest, callback: FdCallback) -> Result<FdWatchId, HostError>;
            fn update_fd_watch(&self, watch: FdWatchId, interest: FdInterest) -> Result<(), HostError>;
            fn unwatch_fd(&self, watch: FdWatchId) -> Result<(), HostError>;
            fn add_timer(&self, deadline: Duration, callback: TimerCallback) -> Result<TimerId, HostError>;
            fn remove_timer(&self, timer: TimerId) -> Result<(), HostError>;
        );
    };
    (@impl $ty:ty; $( fn $name:ident(&self $(, $arg:ident : $argty:ty)*) -> $ret:ty; )*) => {
        impl Host for $ty {
            $(
                fn $name(&self $(, $arg: $argty)*) -> $ret {
                    match self.inner_rc() {
                        Some(inner) => Host::$name(&*inner $(, $arg)*),
                        None => Host::$name(&Gone $(, $arg)*),
                    }
                }
            )*
        }
    };
}

impl ShellHost {
    fn inner_rc(&self) -> Option<Rc<Inner>> {
        self.0.upgrade()
    }
}

forward_host!(FakeHost);
forward_host!(ShellHost);

/// What kind of file a descriptor names, for the call record.
fn fd_kind(fd: BorrowedFd<'_>) -> &'static str {
    use std::os::unix::fs::FileTypeExt as _;
    let Ok(file) = fd.try_clone_to_owned().map(std::fs::File::from) else {
        return "invalid";
    };
    match file.metadata().map(|m| m.file_type()) {
        Ok(t) if t.is_socket() => "socket",
        Ok(t) if t.is_fifo() => "pipe",
        Ok(t) if t.is_char_device() => "char-device",
        Ok(t) if t.is_dir() => "directory",
        Ok(t) if t.is_file() => "file",
        Ok(_) => "other",
        Err(_) => "invalid",
    }
}
