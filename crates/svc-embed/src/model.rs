//! HyperTK, no upstream counterpart: the model of the compositor's state that
//! [`crate::Compositor`] keeps from the registration snapshot and the events.

use hyperwm_embed::clipboard::{SelectionInfo, SelectionKind};
use hyperwm_embed::home::HomeState;
use hyperwm_embed::idle::IdleState;
use hyperwm_embed::keyboard::KeyboardState;
use hyperwm_embed::layer::LayerInfo;
use hyperwm_embed::lock::LockState;
use hyperwm_embed::output::OutputInfo;
use hyperwm_embed::tablet::TabletModeState;
use hyperwm_embed::text_input::TextInputState;
use hyperwm_embed::window::WindowInfo;
use hyperwm_embed::workspace::WorkspaceInfo;
use hyperwm_embed::{Event, OutputId, Snapshot, WindowId, WorkspaceId};

/// The compositor's state as the snapshot and the events since left it.
#[derive(Default)]
pub(crate) struct Model {
    pub outputs: Vec<OutputInfo>,
    pub focused_output: Option<OutputId>,
    pub workspaces: Vec<WorkspaceInfo>,
    pub windows: Vec<WindowInfo>,
    pub focused_window: Option<WindowId>,
    /// Windows by recency of focus, most recent first.
    history: Vec<WindowId>,
    pub layers: Vec<LayerInfo>,
    pub lock: LockState,
    pub idle: IdleState,
    pub tablet: TabletModeState,
    pub keyboard: Option<KeyboardState>,
    pub text_input: Option<TextInputState>,
    pub selections: Vec<SelectionInfo>,
    pub submap: String,
}

/// Replaces the entry with the item's id, or appends the item.
fn upsert<T, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> K) {
    let id = key(&item);
    match items.iter_mut().find(|entry| key(entry) == id) {
        Some(entry) => *entry = item,
        None => items.push(item),
    }
}

impl Model {
    pub fn from_snapshot(snapshot: &Snapshot) -> Model {
        let mut history = snapshot.focus.history.clone();
        if history.is_empty() {
            // A host that fills only the windows' indices.
            let mut indexed: Vec<_> = snapshot
                .windows
                .iter()
                .filter_map(|window| Some((window.focus_history_index?, window.id)))
                .collect();
            indexed.sort_by_key(|(index, _)| *index);
            history = indexed.into_iter().map(|(_, id)| id).collect();
        }
        let focused_output = snapshot
            .focus
            .output
            .or_else(|| snapshot.outputs.iter().find(|o| o.focused).map(|o| o.id));
        Model {
            outputs: snapshot.outputs.clone(),
            focused_output,
            workspaces: snapshot.workspaces.clone(),
            windows: snapshot.windows.clone(),
            focused_window: snapshot.focus.window,
            history,
            layers: snapshot.layers.clone(),
            lock: snapshot.lock,
            idle: snapshot.idle.clone(),
            tablet: snapshot.tablet,
            keyboard: snapshot.keyboard.clone(),
            text_input: snapshot.text_input.clone(),
            selections: snapshot.selections.clone(),
            submap: snapshot.submap.clone(),
        }
    }

    /// Applies an event. `selection` is the host's answer for
    /// `Event::SelectionChanged` (the event names only the kind). Returns
    /// false for an event this version does not know (the contract's enums
    /// are non-exhaustive).
    pub fn apply(&mut self, event: &Event, selection: Option<SelectionInfo>) -> bool {
        match event {
            Event::OutputAdded(info) | Event::OutputChanged(info) => {
                upsert(&mut self.outputs, info.clone(), |o| o.id);
                if info.focused {
                    self.set_focused_output(Some(info.id));
                } else if self.focused_output == Some(info.id) {
                    self.focused_output = None;
                }
            }
            Event::OutputRemoved(id) => {
                self.outputs.retain(|o| o.id != *id);
                if self.focused_output == Some(*id) {
                    self.focused_output = None;
                }
            }
            Event::OutputFocused(id) => self.set_focused_output(Some(*id)),
            Event::WindowOpened(info) | Event::WindowChanged(info) => {
                upsert(&mut self.windows, info.clone(), |w| w.id);
            }
            Event::WindowClosed(id) => {
                self.windows.retain(|w| w.id != *id);
                if self.focused_window == Some(*id) {
                    self.focused_window = None;
                }
                if self.history.contains(id) {
                    self.history.retain(|entry| entry != id);
                    self.reindex_history();
                }
            }
            Event::WindowFocused(id) => {
                self.focused_window = *id;
                if let Some(id) = id {
                    self.history.retain(|entry| entry != id);
                    self.history.insert(0, *id);
                    self.reindex_history();
                }
            }
            Event::WorkspaceCreated(info) | Event::WorkspaceChanged(info) => {
                upsert(&mut self.workspaces, info.clone(), |w| w.id);
            }
            Event::WorkspaceRemoved(id) => {
                self.workspaces.retain(|w| w.id != *id);
                for output in &mut self.outputs {
                    if output.active_workspace == Some(*id) {
                        output.active_workspace = None;
                    }
                    if output.active_special_workspace == Some(*id) {
                        output.active_special_workspace = None;
                    }
                }
            }
            Event::WorkspaceActivated { output, workspace } => {
                if let Some(info) = self.outputs.iter_mut().find(|o| o.id == *output) {
                    info.active_workspace = Some(*workspace);
                }
                for entry in &mut self.workspaces {
                    if !entry.special && entry.output == Some(*output) {
                        entry.visible = entry.id == *workspace;
                    }
                }
            }
            Event::SpecialWorkspaceActivated { output, workspace } => {
                if let Some(info) = self.outputs.iter_mut().find(|o| o.id == *output) {
                    info.active_special_workspace = *workspace;
                }
                for entry in &mut self.workspaces {
                    if entry.special
                        && (entry.output == Some(*output) || Some(entry.id) == *workspace)
                    {
                        entry.visible = Some(entry.id) == *workspace;
                    }
                }
            }
            Event::LayerOpened(info) | Event::LayerChanged(info) => {
                upsert(&mut self.layers, info.clone(), |l| l.id);
            }
            Event::LayerClosed(id) => self.layers.retain(|l| l.id != *id),
            Event::Submap(name) => self.submap.clone_from(name),
            Event::KeyboardChanged(state) => self.keyboard = Some(state.clone()),
            Event::TextInputChanged(state) => self.text_input = state.clone(),
            Event::SelectionChanged(kind) => self.set_selection(*kind, selection),
            Event::IdleChanged(state) => self.idle = state.clone(),
            Event::LockChanged(state) => self.lock = *state,
            Event::TabletModeChanged(state) => self.tablet = *state,
            Event::Home { output, state } => {
                if let Some(info) = self.outputs.iter_mut().find(|o| o.id == *output) {
                    // The windows are (on their way) under the desktop from the
                    // start of the way down until the start of the way back.
                    info.home = matches!(state, HomeState::Entering | HomeState::Entered);
                }
            }
            // Known events that change nothing here; the subscribers see them.
            Event::Presented(_)
            | Event::WindowTextureUpdated { .. }
            | Event::ConfigReloaded
            | Event::BindTriggered { .. }
            | Event::GrabEnded(_)
            | Event::IdleTimeout(_)
            | Event::ImageReleased(_)
            | Event::Notification(_)
            | Event::Screencast { .. }
            | Event::Bell(_)
            | Event::BellSound(_)
            | Event::Overview { .. }
            | Event::Navigation { .. }
            | Event::Custom { .. }
            | Event::Exit => {}
            _ => return false,
        }
        true
    }

    fn set_focused_output(&mut self, id: Option<OutputId>) {
        self.focused_output = id;
        for output in &mut self.outputs {
            output.focused = Some(output.id) == id;
        }
    }

    fn set_selection(&mut self, kind: SelectionKind, selection: Option<SelectionInfo>) {
        self.selections.retain(|s| s.kind != kind);
        if let Some(selection) = selection {
            self.selections.push(selection);
        }
    }

    /// Reorders the windows to the host's stacking order (bottom first).
    /// Windows the host does not list keep their relative order after the
    /// listed ones; an empty list changes nothing.
    pub fn restack(&mut self, order: &[WindowId]) {
        if order.is_empty() {
            return;
        }
        let rank = |id: WindowId| order.iter().position(|entry| *entry == id);
        // Stable: unlisted windows (None) sort after every listed one.
        self.windows
            .sort_by_key(|w| rank(w.id).map_or((1, 0), |index| (0, index)));
    }

    /// Writes the focus history into the windows' indices.
    fn reindex_history(&mut self) {
        for window in &mut self.windows {
            window.focus_history_index = self
                .history
                .iter()
                .position(|id| *id == window.id)
                .map(|index| index as u32);
        }
    }

    pub fn output(&self, id: OutputId) -> Option<&OutputInfo> {
        self.outputs.iter().find(|o| o.id == id)
    }

    pub fn active_workspace(&self, id: OutputId) -> Option<WorkspaceId> {
        self.output(id)?.active_workspace
    }
}
