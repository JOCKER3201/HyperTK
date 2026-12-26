//! HyperTK, no upstream counterpart: the conversion of the toolkit's node
//! descriptions to `accesskit` nodes, the bookkeeping that keeps updates
//! valid, and the conversion of action requests back.
//!
//! Everything here is plain data in, plain data out (no bus, no threads), so
//! that the mapping of `docs/api/hypertk-a11y.md` ("Mapping") is covered by
//! unit tests. The text of a field is exported as `accesskit::Role::TextRun`
//! children (see [`TreeState`] for the run ids): `accesskit` requires the
//! length in bytes of every character, the word starts and the selection in
//! characters of one run, and its consumer indexes characters of a run with
//! a `u8`, so a run holds at most [`MAX_RUN_CHARACTERS`] characters and
//! never spans a line break.

use std::collections::{HashMap, HashSet};
use std::fmt;

use accesskit as ak;
use hypertk_core::geom::Rect;
use unicode_segmentation::UnicodeSegmentation;

use crate::node::{
    Action, ActionRequest, Actions, NodeDesc, NodeId, Orientation, Role, States, TextSelection,
    TreeUpdate,
};

/// The toolkit's name in `accesskit::TreeInfo`.
pub(crate) const TOOLKIT_NAME: &str = "HyperTK";

/// The most characters of one text run: `accesskit_consumer` compares
/// character indexes of a run as `u8`.
pub(crate) const MAX_RUN_CHARACTERS: usize = 255;

/// The most bytes of one character: lengths are `u8` in `accesskit`.
const MAX_CHARACTER_BYTES: usize = 255;

/// Where the run number lives in the id of a text run (bits 48 to 62); the
/// field's id fills bits 0 to 47.
const RUN_SHIFT: u32 = 48;
const FIELD_MASK: u64 = (1 << RUN_SHIFT) - 1;

/// The most runs of one field: the run number has 15 bits.
const MAX_RUNS: usize = (1 << (63 - RUN_SHIFT)) - 1;

/// The id of the `index`th text run of `field`: the first is the field's id
/// with [`NodeId::RESERVED_BIT`], the others carry the index above the field
/// (so a field with several runs has an id below 2^48).
fn run_id(field: u64, index: usize) -> u64 {
    NodeId::RESERVED_BIT | ((index as u64) << RUN_SHIFT) | field
}

/// The field a text run (or any reserved id) belongs to; other ids map to
/// themselves.
pub(crate) fn field_of(id: NodeId) -> NodeId {
    if id.0 & NodeId::RESERVED_BIT == 0 {
        return id;
    }
    let rest = id.0 & !NodeId::RESERVED_BIT;
    if rest >> RUN_SHIFT == 0 {
        NodeId(rest)
    } else {
        NodeId(rest & FIELD_MASK)
    }
}

/// Where one text run lies in its field's text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct RunLayout {
    /// The run's node id.
    pub(crate) id: u64,
    /// Byte offset of the run's first character in the field's text.
    pub(crate) start: usize,
    /// The UTF-8 length of each character of the run.
    pub(crate) lengths: Vec<u8>,
}

impl RunLayout {
    fn end(&self) -> usize {
        self.start
            + self
                .lengths
                .iter()
                .map(|&length| usize::from(length))
                .sum::<usize>()
    }

    /// The byte offset of character `index` (clamped to the run's end).
    fn offset_of(&self, index: usize) -> usize {
        let index = index.min(self.lengths.len());
        self.start
            + self.lengths[..index]
                .iter()
                .map(|&length| usize::from(length))
                .sum::<usize>()
    }
}

/// The run and character index of byte offset `offset` of the text the
/// layouts describe: the start of the next run at a boundary between runs
/// (a caret after a line break is at the start of the next line), the end of
/// the last run at the end of the text, the character before `offset` when
/// it points into the middle of a character.
fn locate(layouts: &[RunLayout], offset: usize) -> Option<ak::TextPosition> {
    let last = layouts.len().checked_sub(1)?;
    for (index, run) in layouts.iter().enumerate() {
        if offset < run.end() || index == last {
            let mut position = run.start;
            let mut character_index = 0;
            for &length in &run.lengths {
                if position + usize::from(length) > offset {
                    break;
                }
                position += usize::from(length);
                character_index += 1;
            }
            return Some(ak::TextPosition {
                node: ak::NodeId(run.id),
                character_index,
            });
        }
    }
    None
}

/// One run before it becomes a node.
struct RunData {
    layout: RunLayout,
    text: String,
    word_starts: Vec<u8>,
    line: usize,
}

/// Splits `text` into runs: one per line (the line break stays at the end of
/// its line, `"\r\n"` counting as one character), long lines in chunks of
/// [`MAX_RUN_CHARACTERS`]; an empty text or a text ending in a line break
/// gets a final empty run, where the caret can be.
fn split_runs(field: u64, text: &str) -> Vec<RunData> {
    let mut runs: Vec<RunData> = Vec::new();
    let mut offset = 0;
    let mut line_index = 0;
    for line in text.split_inclusive('\n') {
        let mut characters: Vec<(usize, &str)> = Vec::new();
        for (start, grapheme) in line.grapheme_indices(true) {
            if grapheme.len() > MAX_CHARACTER_BYTES {
                // A pathological cluster: its code points are the characters.
                for (inner, c) in grapheme.char_indices() {
                    characters.push((start + inner, &grapheme[inner..inner + c.len_utf8()]));
                }
            } else {
                characters.push((start, grapheme));
            }
        }
        let word_starts: HashSet<usize> = line
            .split_word_bound_indices()
            .filter(|(_, segment)| segment.chars().any(char::is_alphanumeric))
            .map(|(start, _)| start)
            .collect();
        for chunk in characters.chunks(MAX_RUN_CHARACTERS) {
            let first = chunk[0].0;
            let (last_start, last) = chunk[chunk.len() - 1];
            let end = last_start + last.len();
            runs.push(RunData {
                layout: RunLayout {
                    id: run_id(field, runs.len()),
                    start: offset + first,
                    lengths: chunk.iter().map(|(_, c)| c.len() as u8).collect(),
                },
                text: line[first..end].to_owned(),
                word_starts: chunk
                    .iter()
                    .enumerate()
                    .filter(|(_, (start, _))| word_starts.contains(start))
                    .map(|(index, _)| index as u8)
                    .collect(),
                line: line_index,
            });
        }
        offset += line.len();
        line_index += 1;
    }
    if text.is_empty() || text.ends_with('\n') {
        runs.push(RunData {
            layout: RunLayout {
                id: run_id(field, runs.len()),
                start: text.len(),
                lengths: Vec::new(),
            },
            text: String::new(),
            word_starts: Vec::new(),
            line: line_index,
        });
    }
    if runs.len() > MAX_RUNS {
        log::warn!(
            "text field {field} needs {} runs; only the first {MAX_RUNS} are exported",
            runs.len()
        );
        runs.truncate(MAX_RUNS);
    }
    runs
}

fn ak_rect(bounds: Rect) -> ak::Rect {
    ak::Rect {
        x0: f64::from(bounds.x),
        y0: f64::from(bounds.y),
        x1: f64::from(bounds.x) + f64::from(bounds.width),
        y1: f64::from(bounds.y) + f64::from(bounds.height),
    }
}

/// The accesskit role of `role` (`named`: the node has an accessible name).
fn map_role(role: Role, named: bool) -> ak::Role {
    match role {
        Role::Unknown => ak::Role::Unknown,
        Role::Window => ak::Role::Window,
        Role::Group if named => ak::Role::Group,
        Role::Group => ak::Role::GenericContainer,
        Role::Label => ak::Role::Label,
        Role::Heading => ak::Role::Heading,
        Role::Button | Role::ToggleButton => ak::Role::Button,
        Role::CheckBox => ak::Role::CheckBox,
        Role::RadioButton => ak::Role::RadioButton,
        Role::Switch => ak::Role::Switch,
        Role::Slider => ak::Role::Slider,
        Role::SpinButton => ak::Role::SpinButton,
        Role::ProgressIndicator => ak::Role::ProgressIndicator,
        Role::TextInput => ak::Role::TextInput,
        Role::PasswordInput => ak::Role::PasswordInput,
        Role::MultilineTextInput => ak::Role::MultilineTextInput,
        Role::Image => ak::Role::Image,
        Role::Link => ak::Role::Link,
        Role::List => ak::Role::List,
        Role::ListItem => ak::Role::ListItem,
        Role::Grid => ak::Role::Grid,
        Role::GridCell => ak::Role::Cell,
        Role::ScrollView => ak::Role::ScrollView,
        Role::TabList => ak::Role::TabList,
        Role::Tab => ak::Role::Tab,
        Role::TabPanel => ak::Role::TabPanel,
        Role::Menu => ak::Role::Menu,
        Role::MenuItem => ak::Role::MenuItem,
        Role::Dialog => ak::Role::Dialog,
        Role::AlertDialog => ak::Role::AlertDialog,
        Role::Alert => ak::Role::Alert,
        Role::Tooltip => ak::Role::Tooltip,
        Role::Separator => ak::Role::Splitter,
        Role::Pane => ak::Role::Pane,
        Role::Status => ak::Role::Status,
    }
}

/// The accesskit actions of `actions`.
fn map_actions(actions: Actions, focusable: bool) -> Vec<ak::Action> {
    const TABLE: [(Actions, ak::Action); 15] = [
        (Actions::CLICK, ak::Action::Click),
        (Actions::FOCUS, ak::Action::Focus),
        (Actions::INCREMENT, ak::Action::Increment),
        (Actions::DECREMENT, ak::Action::Decrement),
        (Actions::EXPAND, ak::Action::Expand),
        (Actions::COLLAPSE, ak::Action::Collapse),
        (Actions::SCROLL_UP, ak::Action::ScrollUp),
        (Actions::SCROLL_DOWN, ak::Action::ScrollDown),
        (Actions::SCROLL_LEFT, ak::Action::ScrollLeft),
        (Actions::SCROLL_RIGHT, ak::Action::ScrollRight),
        (Actions::SCROLL_INTO_VIEW, ak::Action::ScrollIntoView),
        (Actions::SET_VALUE, ak::Action::SetValue),
        (Actions::SET_TEXT_SELECTION, ak::Action::SetTextSelection),
        (
            Actions::REPLACE_SELECTED_TEXT,
            ak::Action::ReplaceSelectedText,
        ),
        (Actions::SHOW_CONTEXT_MENU, ak::Action::ShowContextMenu),
    ];
    let mut result: Vec<ak::Action> = TABLE
        .iter()
        .filter(|(flag, _)| actions.contains(*flag))
        .map(|(_, action)| *action)
        .collect();
    if focusable && !result.contains(&ak::Action::Focus) {
        result.push(ak::Action::Focus);
    }
    result
}

/// The node of `desc` and its text runs (the runs' layouts when it has any).
/// `name_fallback` names the node when `desc.name` is empty.
fn build_node(
    id: NodeId,
    desc: &NodeDesc,
    name_fallback: Option<&str>,
) -> (Vec<(ak::NodeId, ak::Node)>, Option<Vec<RunLayout>>) {
    let name = if desc.name.is_empty() {
        name_fallback.unwrap_or("")
    } else {
        desc.name.as_str()
    };
    let mut node = ak::Node::new(map_role(desc.role, !name.is_empty()));
    if !name.is_empty() {
        node.set_label(name);
    }
    if !desc.description.is_empty() {
        node.set_description(desc.description.as_str());
    }
    let password = desc.role == Role::PasswordInput;
    // accesskit takes the text of a label from its value; the name of the
    // toolkit's label is that text.
    let value = desc
        .value
        .as_deref()
        .filter(|value| !value.is_empty())
        .or((desc.role == Role::Label && !name.is_empty()).then_some(name));
    if let Some(value) = value
        && !password
    {
        node.set_value(value);
    }
    if let Some(placeholder) = desc.placeholder.as_deref()
        && !placeholder.is_empty()
    {
        node.set_placeholder(placeholder);
    }
    if let Some(numeric) = desc.numeric {
        node.set_numeric_value(numeric.value);
        if let Some(min) = numeric.min {
            node.set_min_numeric_value(min);
        }
        if let Some(max) = numeric.max {
            node.set_max_numeric_value(max);
        }
        if let Some(step) = numeric.step {
            node.set_numeric_value_step(step);
        }
    }

    let states = desc.states;
    let checked = if states.contains(States::CHECKABLE) {
        Some(if states.contains(States::MIXED) {
            ak::Toggled::Mixed
        } else if states.contains(States::CHECKED) {
            ak::Toggled::True
        } else {
            ak::Toggled::False
        })
    } else {
        None
    };
    let pressed = states.contains(States::PRESSED);
    let toggled = if pressed {
        Some(ak::Toggled::True)
    } else if desc.role == Role::ToggleButton {
        Some(checked.unwrap_or(ak::Toggled::False))
    } else {
        checked
    };
    if let Some(toggled) = toggled {
        node.set_toggled(toggled);
    }
    if states.contains(States::SELECTABLE) {
        node.set_selected(states.contains(States::SELECTED));
    }
    if states.contains(States::EXPANDABLE) {
        node.set_expanded(states.contains(States::EXPANDED));
    }
    if states.contains(States::DISABLED) {
        node.set_disabled();
    }
    if states.contains(States::READ_ONLY) {
        node.set_read_only();
    }
    if states.contains(States::HIDDEN) {
        node.set_hidden();
    }
    if states.contains(States::BUSY) {
        node.set_busy();
    }
    if states.contains(States::MODAL) {
        node.set_modal();
    }
    if states.contains(States::REQUIRED) {
        node.set_required();
    }
    if states.contains(States::MULTISELECTABLE) {
        node.set_multiselectable();
    }
    if states.contains(States::INVALID) {
        node.set_invalid(ak::Invalid::True);
    }
    for action in map_actions(desc.actions, states.contains(States::FOCUSABLE)) {
        node.add_action(action);
    }
    node.set_bounds(ak_rect(desc.bounds));
    if let Some(orientation) = desc.orientation {
        node.set_orientation(match orientation {
            Orientation::Horizontal => ak::Orientation::Horizontal,
            Orientation::Vertical => ak::Orientation::Vertical,
        });
    }
    if let Some(level) = desc.level {
        // accesskit's levels and positions start at zero.
        node.set_level((level as usize).saturating_sub(1));
    }
    if let Some((position, size)) = desc.position_in_set {
        node.set_position_in_set(position.saturating_sub(1));
        node.set_size_of_set(size);
    }

    let mut children: Vec<ak::NodeId> = desc
        .children
        .iter()
        .map(|child| ak::NodeId(child.0))
        .collect();
    let mut nodes = Vec::new();
    let mut layouts = None;
    let text = desc.text.as_ref().filter(|_| !password);
    if let Some(content) = text {
        if id.0 > FIELD_MASK {
            log::debug!("text field {} has an id too large for text runs", id.0);
        } else {
            let runs = split_runs(id.0, &content.text);
            let layout: Vec<RunLayout> = runs.iter().map(|run| run.layout.clone()).collect();
            if let Some(selection) = content.selection
                && let (Some(anchor), Some(focus)) = (
                    locate(&layout, selection.anchor),
                    locate(&layout, selection.focus),
                )
            {
                node.set_text_selection(ak::TextSelection { anchor, focus });
            }
            for (index, run) in runs.iter().enumerate() {
                let mut run_node = ak::Node::new(ak::Role::TextRun);
                run_node.set_value(run.text.as_str());
                run_node.set_character_lengths(run.layout.lengths.clone());
                run_node.set_word_starts(run.word_starts.clone());
                run_node.set_bounds(ak_rect(desc.bounds));
                if index > 0 && runs[index - 1].line == run.line {
                    run_node.set_previous_on_line(ak::NodeId(runs[index - 1].layout.id));
                }
                if let Some(next) = runs.get(index + 1)
                    && next.line == run.line
                {
                    run_node.set_next_on_line(ak::NodeId(next.layout.id));
                }
                children.push(ak::NodeId(run.layout.id));
                nodes.push((ak::NodeId(run.layout.id), run_node));
            }
            layouts = Some(layout);
        }
    }
    if !children.is_empty() {
        node.set_children(children);
    }
    nodes.insert(0, (ak::NodeId(id.0), node));
    (nodes, layouts)
}

/// Why an update was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum UpdateError {
    /// No root, or the root is not among the nodes.
    MissingRoot,
    /// A node uses an id with the reserved bit.
    ReservedId(NodeId),
    /// A node is listed twice.
    DuplicateNode(NodeId),
    /// A child that is neither in the tree nor in the update.
    MissingChild { parent: NodeId, child: NodeId },
    /// A child with two parents (or a parent among its own descendants).
    DuplicateChild(NodeId),
    /// A listed node that no listed or existing node has as a child.
    Orphan(NodeId),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::MissingRoot => f.write_str("the root is not given or not among the nodes"),
            UpdateError::ReservedId(id) => write!(f, "node {} uses a reserved id", id.0),
            UpdateError::DuplicateNode(id) => write!(f, "node {} is listed twice", id.0),
            UpdateError::MissingChild { parent, child } => {
                write!(f, "node {} has the unknown child {}", parent.0, child.0)
            }
            UpdateError::DuplicateChild(id) => write!(f, "node {} has more than one parent", id.0),
            UpdateError::Orphan(id) => write!(f, "node {} is not reachable from the root", id.0),
        }
    }
}

impl std::error::Error for UpdateError {}

/// What the adapter knows of the tree it handed to accesskit: the shape (to
/// refuse updates accesskit would panic on) and the layout of text runs (to
/// convert action requests back).
///
/// Text runs: the first run of field `n` has the id `n | RESERVED_BIT`
/// (`docs/api/hypertk-a11y.md`); the field's further runs (text with more
/// than one line, or more than [`MAX_RUN_CHARACTERS`] characters in one
/// line) have the run number in bits 48 to 62. A field whose text needs runs
/// has an id below 2^48; larger ids export their text as no run at all.
#[derive(Default)]
pub(crate) struct TreeState {
    children: HashMap<u64, Vec<u64>>,
    root: Option<u64>,
    texts: HashMap<NodeId, Vec<RunLayout>>,
}

impl TreeState {
    /// Forgets the tree (the assistive technology went away).
    pub(crate) fn reset(&mut self) {
        *self = TreeState::default();
    }

    /// Validates `update` against the current tree (or an empty one when
    /// `full`), converts it and takes it over. On an error nothing changes.
    pub(crate) fn apply(
        &mut self,
        update: &TreeUpdate,
        full: bool,
        root_name_fallback: Option<&str>,
    ) -> Result<ak::TreeUpdate, UpdateError> {
        let root = update
            .root
            .map(|root| root.0)
            .or(if full { None } else { self.root })
            .ok_or(UpdateError::MissingRoot)?;

        let mut converted: Vec<(ak::NodeId, ak::Node)> = Vec::new();
        let mut listed: HashSet<u64> = HashSet::new();
        let mut layouts: Vec<(NodeId, Option<Vec<RunLayout>>)> = Vec::new();
        for (id, desc) in &update.nodes {
            if id.0 & NodeId::RESERVED_BIT != 0 {
                return Err(UpdateError::ReservedId(*id));
            }
            if !listed.insert(id.0) {
                return Err(UpdateError::DuplicateNode(*id));
            }
            let fallback = if id.0 == root {
                root_name_fallback
            } else {
                None
            };
            let (nodes, runs) = build_node(*id, desc, fallback);
            converted.extend(nodes);
            layouts.push((*id, runs));
        }

        let mut map: HashMap<u64, Vec<u64>> = if full {
            HashMap::new()
        } else {
            self.children.clone()
        };
        for (id, node) in &converted {
            map.insert(id.0, node.children().iter().map(|child| child.0).collect());
        }
        if !map.contains_key(&root) {
            return Err(UpdateError::MissingRoot);
        }
        let mut reached: HashSet<u64> = HashSet::from([root]);
        let mut stack = vec![root];
        while let Some(parent) = stack.pop() {
            for &child in &map[&parent] {
                if !map.contains_key(&child) {
                    return Err(UpdateError::MissingChild {
                        parent: NodeId(parent),
                        child: NodeId(child),
                    });
                }
                if !reached.insert(child) {
                    return Err(UpdateError::DuplicateChild(NodeId(child)));
                }
                stack.push(child);
            }
        }
        if let Some((id, _)) = converted.iter().find(|(id, _)| !reached.contains(&id.0)) {
            return Err(UpdateError::Orphan(NodeId(id.0)));
        }

        let focus = if reached.contains(&update.focus.0) {
            update.focus.0
        } else {
            log::debug!(
                "focus {} is not in the tree; the root has it instead",
                update.focus.0
            );
            root
        };

        map.retain(|id, _| reached.contains(id));
        self.children = map;
        self.root = Some(root);
        if full {
            self.texts.clear();
        }
        for (id, runs) in layouts {
            self.texts.remove(&id);
            if let Some(runs) = runs {
                self.texts.insert(id, runs);
            }
        }
        self.texts.retain(|field, _| reached.contains(&field.0));

        Ok(ak::TreeUpdate {
            nodes: converted,
            tree: update.root.map(|root| {
                let mut info = ak::TreeInfo::new(ak::NodeId(root.0));
                info.toolkit_name = Some(TOOLKIT_NAME.to_owned());
                info.toolkit_version = Some(env!("CARGO_PKG_VERSION").to_owned());
                info
            }),
            tree_id: ak::TreeId::ROOT,
            focus: ak::NodeId(focus),
        })
    }

    /// Converts an action request of an assistive technology; `None` (logged
    /// at `debug`) for requests HyperTK does not support or that cannot be
    /// resolved. Requests on a text run are redirected to its field.
    pub(crate) fn convert_request(&self, request: &ak::ActionRequest) -> Option<ActionRequest> {
        if request.target_tree != ak::TreeId::ROOT {
            log::debug!("action request for a subtree dropped");
            return None;
        }
        let target = field_of(NodeId(request.target_node.0));
        let action = match request.action {
            ak::Action::Click => Action::Click,
            ak::Action::Focus => Action::Focus,
            ak::Action::Blur => Action::Blur,
            ak::Action::Increment => Action::Increment,
            ak::Action::Decrement => Action::Decrement,
            ak::Action::Expand => Action::Expand,
            ak::Action::Collapse => Action::Collapse,
            ak::Action::ScrollUp => Action::ScrollUp,
            ak::Action::ScrollDown => Action::ScrollDown,
            ak::Action::ScrollLeft => Action::ScrollLeft,
            ak::Action::ScrollRight => Action::ScrollRight,
            ak::Action::ScrollIntoView => Action::ScrollIntoView,
            ak::Action::ShowContextMenu => Action::ShowContextMenu,
            ak::Action::SetValue => match &request.data {
                Some(ak::ActionData::Value(value)) => Action::SetValue(value.to_string()),
                Some(ak::ActionData::NumericValue(value)) => Action::SetNumericValue(*value),
                _ => {
                    log::debug!("SetValue without a value dropped");
                    return None;
                }
            },
            ak::Action::ReplaceSelectedText => match &request.data {
                Some(ak::ActionData::Value(value)) => {
                    Action::ReplaceSelectedText(value.to_string())
                }
                _ => {
                    log::debug!("ReplaceSelectedText without text dropped");
                    return None;
                }
            },
            ak::Action::SetTextSelection => match &request.data {
                Some(ak::ActionData::SetTextSelection(selection)) => {
                    let anchor = self.offset_of(target, selection.anchor)?;
                    let focus = self.offset_of(target, selection.focus)?;
                    Action::SetTextSelection(TextSelection { anchor, focus })
                }
                _ => {
                    log::debug!("SetTextSelection without a selection dropped");
                    return None;
                }
            },
            other => {
                log::debug!("unsupported action {other:?} dropped");
                return None;
            }
        };
        Some(ActionRequest { target, action })
    }

    /// The byte offset in `field`'s text of a position in one of its runs.
    fn offset_of(&self, field: NodeId, position: ak::TextPosition) -> Option<usize> {
        let run = self
            .texts
            .get(&field)
            .and_then(|runs| runs.iter().find(|run| run.id == position.node.0));
        if run.is_none() {
            log::debug!(
                "text position in an unknown run of node {} dropped",
                field.0
            );
        }
        run.map(|run| run.offset_of(position.character_index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{NumericValue, TextContent};

    fn desc(role: Role, name: &str) -> NodeDesc {
        NodeDesc {
            role,
            name: name.to_owned(),
            ..NodeDesc::default()
        }
    }

    /// A one-node update, the node being the root.
    fn root_update(node: NodeDesc) -> TreeUpdate {
        TreeUpdate {
            nodes: vec![(NodeId(1), node)],
            root: Some(NodeId(1)),
            focus: NodeId(1),
        }
    }

    /// Converts `node` as the root of a tree and returns accesskit's version.
    fn convert(node: NodeDesc) -> ak::Node {
        let mut state = TreeState::default();
        let update = state.apply(&root_update(node), true, None).unwrap();
        update.nodes.into_iter().next().unwrap().1
    }

    #[test]
    fn roles_follow_the_mapping_table() {
        let table = [
            (Role::Unknown, ak::Role::Unknown),
            (Role::Window, ak::Role::Window),
            (Role::Label, ak::Role::Label),
            (Role::Heading, ak::Role::Heading),
            (Role::Button, ak::Role::Button),
            (Role::ToggleButton, ak::Role::Button),
            (Role::CheckBox, ak::Role::CheckBox),
            (Role::RadioButton, ak::Role::RadioButton),
            (Role::Switch, ak::Role::Switch),
            (Role::Slider, ak::Role::Slider),
            (Role::SpinButton, ak::Role::SpinButton),
            (Role::ProgressIndicator, ak::Role::ProgressIndicator),
            (Role::TextInput, ak::Role::TextInput),
            (Role::PasswordInput, ak::Role::PasswordInput),
            (Role::MultilineTextInput, ak::Role::MultilineTextInput),
            (Role::Image, ak::Role::Image),
            (Role::Link, ak::Role::Link),
            (Role::List, ak::Role::List),
            (Role::ListItem, ak::Role::ListItem),
            (Role::Grid, ak::Role::Grid),
            (Role::GridCell, ak::Role::Cell),
            (Role::ScrollView, ak::Role::ScrollView),
            (Role::TabList, ak::Role::TabList),
            (Role::Tab, ak::Role::Tab),
            (Role::TabPanel, ak::Role::TabPanel),
            (Role::Menu, ak::Role::Menu),
            (Role::MenuItem, ak::Role::MenuItem),
            (Role::Dialog, ak::Role::Dialog),
            (Role::AlertDialog, ak::Role::AlertDialog),
            (Role::Alert, ak::Role::Alert),
            (Role::Tooltip, ak::Role::Tooltip),
            (Role::Separator, ak::Role::Splitter),
            (Role::Pane, ak::Role::Pane),
            (Role::Status, ak::Role::Status),
        ];
        for (role, expected) in table {
            assert_eq!(convert(desc(role, "x")).role(), expected, "{role:?}");
        }
    }

    #[test]
    fn a_group_is_generic_unless_it_is_named() {
        assert_eq!(
            convert(desc(Role::Group, "")).role(),
            ak::Role::GenericContainer
        );
        assert_eq!(convert(desc(Role::Group, "Tools")).role(), ak::Role::Group);
    }

    #[test]
    fn strings_are_set_only_when_not_empty() {
        let mut node = desc(Role::TextInput, "Search");
        node.description = "Finds things".to_owned();
        node.value = Some("abc".to_owned());
        node.placeholder = Some("Type here".to_owned());
        let converted = convert(node);
        assert_eq!(converted.label(), Some("Search"));
        assert_eq!(converted.description(), Some("Finds things"));
        assert_eq!(converted.value(), Some("abc"));
        assert_eq!(converted.placeholder(), Some("Type here"));

        let mut empty = desc(Role::TextInput, "");
        empty.value = Some(String::new());
        empty.placeholder = Some(String::new());
        let converted = convert(empty);
        assert_eq!(converted.label(), None);
        assert_eq!(converted.description(), None);
        assert_eq!(converted.value(), None);
        assert_eq!(converted.placeholder(), None);
    }

    #[test]
    fn a_label_carries_its_text_as_the_value() {
        let converted = convert(desc(Role::Label, "Hello"));
        assert_eq!(converted.label(), Some("Hello"));
        assert_eq!(converted.value(), Some("Hello"));
        // An explicit value wins; other roles keep their value to themselves.
        let mut own = desc(Role::Label, "Hello");
        own.value = Some("Hi".to_owned());
        assert_eq!(convert(own).value(), Some("Hi"));
        assert_eq!(convert(desc(Role::Button, "Hello")).value(), None);
        assert_eq!(convert(desc(Role::Label, "")).value(), None);
    }

    #[test]
    fn a_password_exports_neither_value_nor_text() {
        let mut node = desc(Role::PasswordInput, "Password");
        node.value = Some("hunter2".to_owned());
        node.text = Some(TextContent {
            text: "hunter2".to_owned(),
            selection: Some(TextSelection {
                anchor: 0,
                focus: 7,
            }),
        });
        let mut state = TreeState::default();
        let update = state.apply(&root_update(node), true, None).unwrap();
        assert_eq!(update.nodes.len(), 1, "no text run");
        let converted = &update.nodes[0].1;
        assert_eq!(converted.role(), ak::Role::PasswordInput);
        assert_eq!(converted.value(), None);
        assert!(converted.children().is_empty());
        assert!(converted.text_selection().is_none());
    }

    #[test]
    fn numeric_values_are_mapped() {
        let mut node = desc(Role::Slider, "Volume");
        node.numeric = Some(NumericValue {
            value: 0.5,
            min: Some(0.0),
            max: Some(1.0),
            step: Some(0.1),
        });
        let converted = convert(node);
        assert_eq!(converted.numeric_value(), Some(0.5));
        assert_eq!(converted.min_numeric_value(), Some(0.0));
        assert_eq!(converted.max_numeric_value(), Some(1.0));
        assert_eq!(converted.numeric_value_step(), Some(0.1));

        let mut open = desc(Role::ProgressIndicator, "Loading");
        open.numeric = Some(NumericValue {
            value: 3.0,
            min: None,
            max: None,
            step: None,
        });
        let converted = convert(open);
        assert_eq!(converted.numeric_value(), Some(3.0));
        assert_eq!(converted.min_numeric_value(), None);
        assert_eq!(converted.max_numeric_value(), None);
        assert_eq!(converted.numeric_value_step(), None);
    }

    #[test]
    fn checkable_states_become_toggled() {
        let toggled = |states: States| {
            let mut node = desc(Role::CheckBox, "Option");
            node.states = states;
            convert(node).toggled()
        };
        assert_eq!(toggled(States::NONE), None);
        assert_eq!(toggled(States::CHECKABLE), Some(ak::Toggled::False));
        assert_eq!(
            toggled(States::CHECKABLE | States::CHECKED),
            Some(ak::Toggled::True)
        );
        assert_eq!(
            toggled(States::CHECKABLE | States::MIXED),
            Some(ak::Toggled::Mixed)
        );
        assert_eq!(
            toggled(States::CHECKABLE | States::CHECKED | States::MIXED),
            Some(ak::Toggled::Mixed)
        );
        // CHECKED alone does not make a node checkable.
        assert_eq!(toggled(States::CHECKED), None);
    }

    #[test]
    fn toggle_buttons_are_buttons_with_a_toggled_state() {
        let button = |states: States| {
            let mut node = desc(Role::ToggleButton, "Mute");
            node.states = states;
            convert(node)
        };
        let off = button(States::NONE);
        assert_eq!(off.role(), ak::Role::Button);
        assert_eq!(off.toggled(), Some(ak::Toggled::False));
        assert_eq!(button(States::PRESSED).toggled(), Some(ak::Toggled::True));
        assert_eq!(
            button(States::CHECKABLE | States::CHECKED).toggled(),
            Some(ak::Toggled::True)
        );
        // A plain button has no toggled state.
        assert_eq!(convert(desc(Role::Button, "Go")).toggled(), None);
    }

    #[test]
    fn selection_and_expansion_are_booleans() {
        let convert_states = |states: States| {
            let mut node = desc(Role::ListItem, "Item");
            node.states = states;
            convert(node)
        };
        let plain = convert_states(States::NONE);
        assert_eq!(plain.is_selected(), None);
        assert_eq!(plain.is_expanded(), None);
        let unselected = convert_states(States::SELECTABLE | States::EXPANDABLE);
        assert_eq!(unselected.is_selected(), Some(false));
        assert_eq!(unselected.is_expanded(), Some(false));
        let both = convert_states(
            States::SELECTABLE | States::SELECTED | States::EXPANDABLE | States::EXPANDED,
        );
        assert_eq!(both.is_selected(), Some(true));
        assert_eq!(both.is_expanded(), Some(true));
    }

    #[test]
    fn flag_states_are_mapped() {
        let all = States::DISABLED
            | States::READ_ONLY
            | States::HIDDEN
            | States::BUSY
            | States::MODAL
            | States::REQUIRED
            | States::MULTISELECTABLE
            | States::INVALID;
        let mut node = desc(Role::Dialog, "Settings");
        node.states = all;
        let converted = convert(node);
        assert!(converted.is_disabled());
        assert!(converted.is_read_only());
        assert!(converted.is_hidden());
        assert!(converted.is_busy());
        assert!(converted.is_modal());
        assert!(converted.is_required());
        assert!(converted.is_multiselectable());
        assert_eq!(converted.invalid(), Some(ak::Invalid::True));

        let plain = convert(desc(Role::Dialog, "Settings"));
        assert!(!plain.is_disabled());
        assert!(!plain.is_read_only());
        assert!(!plain.is_hidden());
        assert!(!plain.is_busy());
        assert!(!plain.is_modal());
        assert!(!plain.is_required());
        assert!(!plain.is_multiselectable());
        assert_eq!(plain.invalid(), None);
    }

    #[test]
    fn actions_and_focusability_are_mapped() {
        let mut node = desc(Role::Button, "Go");
        node.actions = Actions::CLICK | Actions::SCROLL_INTO_VIEW | Actions::SHOW_CONTEXT_MENU;
        let converted = convert(node);
        assert!(converted.supports_action(ak::Action::Click));
        assert!(converted.supports_action(ak::Action::ScrollIntoView));
        assert!(converted.supports_action(ak::Action::ShowContextMenu));
        assert!(!converted.supports_action(ak::Action::Focus));
        assert!(!converted.supports_action(ak::Action::Increment));

        let mut focusable = desc(Role::Button, "Go");
        focusable.states = States::FOCUSABLE;
        assert!(convert(focusable).supports_action(ak::Action::Focus));

        let every = [
            (Actions::CLICK, ak::Action::Click),
            (Actions::FOCUS, ak::Action::Focus),
            (Actions::INCREMENT, ak::Action::Increment),
            (Actions::DECREMENT, ak::Action::Decrement),
            (Actions::EXPAND, ak::Action::Expand),
            (Actions::COLLAPSE, ak::Action::Collapse),
            (Actions::SCROLL_UP, ak::Action::ScrollUp),
            (Actions::SCROLL_DOWN, ak::Action::ScrollDown),
            (Actions::SCROLL_LEFT, ak::Action::ScrollLeft),
            (Actions::SCROLL_RIGHT, ak::Action::ScrollRight),
            (Actions::SCROLL_INTO_VIEW, ak::Action::ScrollIntoView),
            (Actions::SET_VALUE, ak::Action::SetValue),
            (Actions::SET_TEXT_SELECTION, ak::Action::SetTextSelection),
            (
                Actions::REPLACE_SELECTED_TEXT,
                ak::Action::ReplaceSelectedText,
            ),
            (Actions::SHOW_CONTEXT_MENU, ak::Action::ShowContextMenu),
        ];
        for (flag, action) in every {
            let mut node = desc(Role::Slider, "Each");
            node.actions = flag;
            let converted = convert(node);
            assert!(converted.supports_action(action), "{action:?}");
            for (_, other) in every.iter().filter(|(other, _)| *other != flag) {
                assert!(
                    !converted.supports_action(*other),
                    "{action:?} brings {other:?}"
                );
            }
        }
    }

    #[test]
    fn bounds_and_layout_hints_are_mapped() {
        let mut node = desc(Role::ListItem, "Third");
        node.bounds = Rect::new(10.0, 20.0, 30.0, 40.0);
        node.orientation = Some(Orientation::Horizontal);
        node.level = Some(2);
        node.position_in_set = Some((3, 7));
        let converted = convert(node);
        assert_eq!(
            converted.bounds(),
            Some(ak::Rect {
                x0: 10.0,
                y0: 20.0,
                x1: 40.0,
                y1: 60.0
            })
        );
        assert_eq!(converted.orientation(), Some(ak::Orientation::Horizontal));
        // accesskit counts levels and positions from zero.
        assert_eq!(converted.level(), Some(1));
        assert_eq!(converted.position_in_set(), Some(2));
        assert_eq!(converted.size_of_set(), Some(7));
    }

    #[test]
    fn children_keep_their_order() {
        let mut state = TreeState::default();
        let mut root = desc(Role::Window, "Main");
        root.children = vec![NodeId(30), NodeId(10), NodeId(20)];
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(1), root),
                (NodeId(10), desc(Role::Button, "a")),
                (NodeId(20), desc(Role::Button, "b")),
                (NodeId(30), desc(Role::Button, "c")),
            ],
            root: Some(NodeId(1)),
            focus: NodeId(20),
        };
        let converted = state.apply(&update, true, None).unwrap();
        let root = &converted.nodes[0].1;
        assert_eq!(
            root.children(),
            &[ak::NodeId(30), ak::NodeId(10), ak::NodeId(20)]
        );
        assert_eq!(converted.focus, ak::NodeId(20));
        assert_eq!(converted.tree_id, ak::TreeId::ROOT);
        let info = converted.tree.unwrap();
        assert_eq!(info.root, ak::NodeId(1));
        assert_eq!(info.toolkit_name.as_deref(), Some("HyperTK"));
        assert_eq!(info.toolkit_version.as_deref(), Some("0.0.1"));
    }

    #[test]
    fn the_root_takes_the_fallback_name() {
        let mut state = TreeState::default();
        let update = state
            .apply(&root_update(desc(Role::Window, "")), true, Some("Settings"))
            .unwrap();
        assert_eq!(update.nodes[0].1.label(), Some("Settings"));
        let mut state = TreeState::default();
        let update = state
            .apply(
                &root_update(desc(Role::Window, "Own")),
                true,
                Some("Settings"),
            )
            .unwrap();
        assert_eq!(update.nodes[0].1.label(), Some("Own"));
    }

    fn text_field(text: &str, selection: Option<(usize, usize)>) -> NodeDesc {
        let mut node = desc(Role::TextInput, "Field");
        node.text = Some(TextContent {
            text: text.to_owned(),
            selection: selection.map(|(anchor, focus)| TextSelection { anchor, focus }),
        });
        node
    }

    /// The nodes of a window holding one text field (id 2).
    fn field_tree(field: NodeDesc) -> (TreeState, ak::TreeUpdate) {
        let mut root = desc(Role::Window, "Main");
        root.children = vec![NodeId(2)];
        let update = TreeUpdate {
            nodes: vec![(NodeId(1), root), (NodeId(2), field)],
            root: Some(NodeId(1)),
            focus: NodeId(2),
        };
        let mut state = TreeState::default();
        let converted = state.apply(&update, true, None).unwrap();
        (state, converted)
    }

    fn node_of(update: &ak::TreeUpdate, id: u64) -> &ak::Node {
        &update
            .nodes
            .iter()
            .find(|(node, _)| node.0 == id)
            .unwrap()
            .1
    }

    #[test]
    fn a_text_field_gets_one_text_run() {
        // "héllo wörld": é and ö take two bytes.
        let text = "h\u{e9}llo w\u{f6}rld";
        let (_, update) = field_tree(text_field(text, Some((1, 8))));
        let run_id = 2 | NodeId::RESERVED_BIT;
        let field = node_of(&update, 2);
        assert_eq!(field.children(), &[ak::NodeId(run_id)]);
        let run = node_of(&update, run_id);
        assert_eq!(run.role(), ak::Role::TextRun);
        assert_eq!(run.value(), Some(text));
        assert_eq!(run.character_lengths(), &[1, 2, 1, 1, 1, 1, 1, 2, 1, 1, 1]);
        assert_eq!(run.word_starts(), &[0, 6]);
        // Byte 1 is the start of "é" (character 1), byte 8 the start of "ö"
        // (character 7: "héllo w" takes 8 bytes).
        assert_eq!(
            field.text_selection(),
            Some(&ak::TextSelection {
                anchor: ak::TextPosition {
                    node: ak::NodeId(run_id),
                    character_index: 1
                },
                focus: ak::TextPosition {
                    node: ak::NodeId(run_id),
                    character_index: 7
                },
            })
        );
    }

    #[test]
    fn a_selection_at_the_end_of_the_text_is_after_the_last_character() {
        let (_, update) = field_tree(text_field("ab", Some((2, 2))));
        let run_id = 2 | NodeId::RESERVED_BIT;
        let selection = node_of(&update, 2).text_selection().unwrap();
        assert_eq!(selection.anchor.character_index, 2);
        assert_eq!(selection.focus, selection.anchor);
        assert_eq!(selection.focus.node, ak::NodeId(run_id));
    }

    #[test]
    fn an_empty_field_has_an_empty_run_for_the_caret() {
        let (_, update) = field_tree(text_field("", Some((0, 0))));
        let run = node_of(&update, 2 | NodeId::RESERVED_BIT);
        assert_eq!(run.value(), Some(""));
        assert!(run.character_lengths().is_empty());
        assert!(node_of(&update, 2).text_selection().is_some());
    }

    #[test]
    fn grapheme_clusters_are_one_character() {
        // "e" + combining acute (3 bytes), a family emoji (18 bytes), "a".
        let text = "e\u{301}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}a";
        let (_, update) = field_tree(text_field(text, None));
        let run = node_of(&update, 2 | NodeId::RESERVED_BIT);
        assert_eq!(run.character_lengths(), &[3, 18, 1]);
        assert_eq!(
            run.character_lengths()
                .iter()
                .map(|&length| usize::from(length))
                .sum::<usize>(),
            text.len()
        );
    }

    #[test]
    fn words_start_where_alphanumeric_segments_start() {
        let (_, update) = field_tree(text_field("  one, two3 -- x", None));
        let run = node_of(&update, 2 | NodeId::RESERVED_BIT);
        // "one" at 2, "two3" at 7, "x" at 15.
        assert_eq!(run.word_starts(), &[2, 7, 15]);
    }

    #[test]
    fn lines_become_runs_linked_on_a_line() {
        let text = "ab\ncd\n";
        let (state, update) = field_tree(text_field(text, Some((3, 6))));
        let first = 2 | NodeId::RESERVED_BIT;
        let second = first | (1 << 48);
        let third = first | (2 << 48);
        assert_eq!(
            node_of(&update, 2).children(),
            &[ak::NodeId(first), ak::NodeId(second), ak::NodeId(third)]
        );
        assert_eq!(node_of(&update, first).value(), Some("ab\n"));
        assert_eq!(node_of(&update, second).value(), Some("cd\n"));
        assert_eq!(node_of(&update, third).value(), Some(""));
        // Different lines are not linked.
        assert_eq!(node_of(&update, first).next_on_line(), None);
        assert_eq!(node_of(&update, second).previous_on_line(), None);
        // The selection runs from the start of "cd" to the final empty run.
        let selection = node_of(&update, 2).text_selection().unwrap();
        assert_eq!(selection.anchor.node, ak::NodeId(second));
        assert_eq!(selection.anchor.character_index, 0);
        assert_eq!(selection.focus.node, ak::NodeId(third));
        assert_eq!(selection.focus.character_index, 0);
        // Requests on any run are redirected to the field.
        for run in [first, second, third] {
            assert_eq!(field_of(NodeId(run)), NodeId(2));
        }
        drop(state);
    }

    #[test]
    fn a_long_line_is_split_and_linked() {
        let text = "x".repeat(300);
        let (_, update) = field_tree(text_field(&text, Some((255, 255))));
        let first = 2 | NodeId::RESERVED_BIT;
        let second = first | (1 << 48);
        assert_eq!(node_of(&update, first).character_lengths().len(), 255);
        assert_eq!(node_of(&update, second).character_lengths().len(), 45);
        assert_eq!(
            node_of(&update, first).next_on_line(),
            Some(ak::NodeId(second))
        );
        assert_eq!(
            node_of(&update, second).previous_on_line(),
            Some(ak::NodeId(first))
        );
        let selection = node_of(&update, 2).text_selection().unwrap();
        assert_eq!(selection.focus.node, ak::NodeId(second));
        assert_eq!(selection.focus.character_index, 0);
    }

    #[test]
    fn a_crlf_is_one_character() {
        let (_, update) = field_tree(text_field("a\r\nb", None));
        assert_eq!(
            node_of(&update, 2 | NodeId::RESERVED_BIT).character_lengths(),
            &[1, 2]
        );
    }

    fn request(target: u64, action: ak::Action, data: Option<ak::ActionData>) -> ak::ActionRequest {
        ak::ActionRequest {
            action,
            target_tree: ak::TreeId::ROOT,
            target_node: ak::NodeId(target),
            data,
        }
    }

    #[test]
    fn requests_convert_back() {
        let (state, _) = field_tree(text_field("h\u{e9}llo", Some((0, 0))));
        let plain = [
            (ak::Action::Click, Action::Click),
            (ak::Action::Focus, Action::Focus),
            (ak::Action::Blur, Action::Blur),
            (ak::Action::Increment, Action::Increment),
            (ak::Action::Decrement, Action::Decrement),
            (ak::Action::Expand, Action::Expand),
            (ak::Action::Collapse, Action::Collapse),
            (ak::Action::ScrollUp, Action::ScrollUp),
            (ak::Action::ScrollDown, Action::ScrollDown),
            (ak::Action::ScrollLeft, Action::ScrollLeft),
            (ak::Action::ScrollRight, Action::ScrollRight),
            (ak::Action::ScrollIntoView, Action::ScrollIntoView),
            (ak::Action::ShowContextMenu, Action::ShowContextMenu),
        ];
        for (from, to) in plain {
            assert_eq!(
                state.convert_request(&request(2, from, None)),
                Some(ActionRequest {
                    target: NodeId(2),
                    action: to
                })
            );
        }
        let value = state.convert_request(&request(
            2,
            ak::Action::SetValue,
            Some(ak::ActionData::Value("new".into())),
        ));
        assert_eq!(value.unwrap().action, Action::SetValue("new".to_owned()));
        let number = state.convert_request(&request(
            2,
            ak::Action::SetValue,
            Some(ak::ActionData::NumericValue(0.25)),
        ));
        assert_eq!(number.unwrap().action, Action::SetNumericValue(0.25));
        let replace = state.convert_request(&request(
            2,
            ak::Action::ReplaceSelectedText,
            Some(ak::ActionData::Value("x".into())),
        ));
        assert_eq!(
            replace.unwrap().action,
            Action::ReplaceSelectedText("x".to_owned())
        );
    }

    #[test]
    fn requests_without_their_data_or_unsupported_are_dropped() {
        let (state, _) = field_tree(text_field("abc", None));
        for action in [
            ak::Action::SetValue,
            ak::Action::ReplaceSelectedText,
            ak::Action::SetTextSelection,
            ak::Action::CustomAction,
            ak::Action::HideTooltip,
            ak::Action::ShowTooltip,
            ak::Action::ScrollToPoint,
            ak::Action::SetScrollOffset,
            ak::Action::SetSequentialFocusNavigationStartingPoint,
        ] {
            assert_eq!(
                state.convert_request(&request(2, action, None)),
                None,
                "{action:?}"
            );
        }
        let mut subtree = request(2, ak::Action::Click, None);
        subtree.target_tree = ak::TreeId(accesskit::Uuid::from_u128(7));
        assert_eq!(state.convert_request(&subtree), None);
    }

    #[test]
    fn text_run_requests_are_redirected_and_selections_become_byte_offsets() {
        // "héllo": é takes two bytes.
        let (state, _) = field_tree(text_field("h\u{e9}llo", Some((0, 0))));
        let run = 2 | NodeId::RESERVED_BIT;
        let click = state.convert_request(&request(run, ak::Action::Click, None));
        assert_eq!(click.unwrap().target, NodeId(2));

        let selection = ak::TextSelection {
            anchor: ak::TextPosition {
                node: ak::NodeId(run),
                character_index: 2,
            },
            focus: ak::TextPosition {
                node: ak::NodeId(run),
                character_index: 5,
            },
        };
        let converted = state
            .convert_request(&request(
                run,
                ak::Action::SetTextSelection,
                Some(ak::ActionData::SetTextSelection(selection)),
            ))
            .unwrap();
        assert_eq!(converted.target, NodeId(2));
        // Character 2 starts at byte 3, character 5 is the end (6 bytes).
        assert_eq!(
            converted.action,
            Action::SetTextSelection(TextSelection {
                anchor: 3,
                focus: 6
            })
        );

        // A position in a run that does not exist is dropped.
        let unknown = ak::TextSelection {
            anchor: ak::TextPosition {
                node: ak::NodeId(run | (5 << 48)),
                character_index: 0,
            },
            focus: selection.focus,
        };
        assert_eq!(
            state.convert_request(&request(
                run,
                ak::Action::SetTextSelection,
                Some(ak::ActionData::SetTextSelection(unknown)),
            )),
            None
        );
    }

    #[test]
    fn selection_offsets_round_trip_across_runs() {
        let text = "h\u{e9}\nxyz\n";
        let (state, update) = field_tree(text_field(text, Some((0, 0))));
        let layouts = &state.texts[&NodeId(2)];
        assert_eq!(layouts.len(), 3);
        // Every byte offset at a character boundary maps to a position that
        // converts back to the same offset.
        for offset in [0, 1, 3, 4, 5, 6, 7, 8] {
            let position = locate(layouts, offset).unwrap();
            let run = layouts
                .iter()
                .find(|run| run.id == position.node.0)
                .unwrap();
            assert_eq!(
                run.offset_of(position.character_index),
                offset,
                "offset {offset}"
            );
        }
        // The middle of "é" rounds down to its start.
        let middle = locate(layouts, 2).unwrap();
        assert_eq!(middle.character_index, 1);
        // An offset beyond the text is the end of the text.
        let beyond = locate(layouts, 100).unwrap();
        assert_eq!(beyond.node, ak::NodeId(layouts[2].id));
        drop(update);
    }

    #[test]
    fn text_fields_with_large_ids_export_no_runs() {
        let mut root = desc(Role::Window, "Main");
        let big = 1u64 << 50;
        root.children = vec![NodeId(big)];
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(1), root),
                (NodeId(big), text_field("abc", Some((0, 0)))),
            ],
            root: Some(NodeId(1)),
            focus: NodeId(1),
        };
        let mut state = TreeState::default();
        let converted = state.apply(&update, true, None).unwrap();
        assert_eq!(converted.nodes.len(), 2);
        assert!(converted.nodes[1].1.children().is_empty());
    }

    fn tree(children: &[(u64, &[u64])]) -> TreeUpdate {
        TreeUpdate {
            nodes: children
                .iter()
                .map(|(id, kids)| {
                    let mut node = desc(Role::Group, "g");
                    node.children = kids.iter().copied().map(NodeId).collect();
                    (NodeId(*id), node)
                })
                .collect(),
            root: Some(NodeId(children[0].0)),
            focus: NodeId(children[0].0),
        }
    }

    #[test]
    fn partial_updates_replace_nodes_and_prune_removed_subtrees() {
        let mut state = TreeState::default();
        state
            .apply(
                &tree(&[(1, &[2, 3]), (2, &[4]), (3, &[]), (4, &[])]),
                true,
                None,
            )
            .unwrap();

        // Node 2 loses its child 4 and gains 5.
        let update = TreeUpdate {
            nodes: vec![
                (NodeId(2), {
                    let mut node = desc(Role::Group, "g");
                    node.children = vec![NodeId(5)];
                    node
                }),
                (NodeId(5), desc(Role::Button, "new")),
            ],
            root: None,
            focus: NodeId(5),
        };
        let converted = state.apply(&update, false, None).unwrap();
        assert!(converted.tree.is_none());
        assert_eq!(converted.focus, ak::NodeId(5));
        assert!(
            !state.children.contains_key(&4),
            "the removed child is forgotten"
        );
        assert_eq!(state.children[&2], vec![5]);

        // The removed node cannot be used as a child any more.
        let stale = TreeUpdate {
            nodes: vec![(NodeId(3), {
                let mut node = desc(Role::Group, "g");
                node.children = vec![NodeId(4)];
                node
            })],
            root: None,
            focus: NodeId(1),
        };
        assert_eq!(
            state.apply(&stale, false, None).unwrap_err(),
            UpdateError::MissingChild {
                parent: NodeId(3),
                child: NodeId(4)
            }
        );
    }

    #[test]
    fn a_node_can_move_to_another_parent() {
        let mut state = TreeState::default();
        state
            .apply(
                &tree(&[(1, &[2, 3]), (2, &[4]), (3, &[]), (4, &[])]),
                true,
                None,
            )
            .unwrap();
        let moved = TreeUpdate {
            nodes: vec![
                (NodeId(2), desc(Role::Group, "g")),
                (NodeId(3), {
                    let mut node = desc(Role::Group, "g");
                    node.children = vec![NodeId(4)];
                    node
                }),
            ],
            root: None,
            focus: NodeId(1),
        };
        state.apply(&moved, false, None).unwrap();
        assert_eq!(state.children[&3], vec![4]);
        assert!(state.children[&2].is_empty());
    }

    #[test]
    fn invalid_updates_are_refused_and_change_nothing() {
        let mut state = TreeState::default();
        let first = tree(&[(1, &[2]), (2, &[])]);
        state.apply(&first, true, None).unwrap();

        // No root in a full update.
        let mut no_root = first.clone();
        no_root.root = None;
        assert_eq!(
            state.apply(&no_root, true, None),
            Err(UpdateError::MissingRoot)
        );
        // A root that is not among the nodes.
        let mut wrong_root = first.clone();
        wrong_root.root = Some(NodeId(9));
        assert_eq!(
            state.apply(&wrong_root, true, None),
            Err(UpdateError::MissingRoot)
        );
        // A missing child.
        assert_eq!(
            state.apply(&tree(&[(1, &[2, 7]), (2, &[])]), true, None),
            Err(UpdateError::MissingChild {
                parent: NodeId(1),
                child: NodeId(7)
            })
        );
        // Two parents.
        assert_eq!(
            state.apply(&tree(&[(1, &[2, 3]), (2, &[3]), (3, &[])]), true, None),
            Err(UpdateError::DuplicateChild(NodeId(3)))
        );
        // A child twice under one parent.
        assert_eq!(
            state.apply(&tree(&[(1, &[2, 2]), (2, &[])]), true, None),
            Err(UpdateError::DuplicateChild(NodeId(2)))
        );
        // A cycle through the root.
        assert_eq!(
            state.apply(&tree(&[(1, &[2]), (2, &[1])]), true, None),
            Err(UpdateError::DuplicateChild(NodeId(1)))
        );
        // A node nobody owns.
        assert_eq!(
            state.apply(&tree(&[(1, &[]), (5, &[])]), true, None),
            Err(UpdateError::Orphan(NodeId(5)))
        );
        // A node listed twice.
        let mut twice = tree(&[(1, &[2]), (2, &[])]);
        twice.nodes.push(twice.nodes[1].clone());
        assert_eq!(
            state.apply(&twice, true, None),
            Err(UpdateError::DuplicateNode(NodeId(2)))
        );
        // A reserved id.
        let mut reserved = tree(&[(1, &[]), (2, &[])]);
        reserved.nodes[1].0 = NodeId(NodeId::RESERVED_BIT | 2);
        assert_eq!(
            state.apply(&reserved, true, None),
            Err(UpdateError::ReservedId(NodeId(NodeId::RESERVED_BIT | 2)))
        );
        // A partial update of a node that is not under the root.
        let lost = TreeUpdate {
            nodes: vec![(NodeId(8), desc(Role::Group, "g"))],
            root: None,
            focus: NodeId(1),
        };
        assert_eq!(
            state.apply(&lost, false, None),
            Err(UpdateError::Orphan(NodeId(8)))
        );

        // The tree is still the first one.
        assert_eq!(state.children[&1], vec![2]);
    }

    #[test]
    fn the_focus_falls_back_to_the_root() {
        let mut state = TreeState::default();
        let mut update = tree(&[(1, &[])]);
        update.focus = NodeId(42);
        let converted = state.apply(&update, true, None).unwrap();
        assert_eq!(converted.focus, ak::NodeId(1));
    }

    #[test]
    fn a_full_update_replaces_the_whole_tree() {
        let mut state = TreeState::default();
        state
            .apply(&tree(&[(1, &[2, 3]), (2, &[]), (3, &[])]), true, None)
            .unwrap();
        state
            .apply(&tree(&[(1, &[2]), (2, &[])]), true, None)
            .unwrap();
        assert!(!state.children.contains_key(&3));
        state.reset();
        assert_eq!(
            state.apply(&tree(&[(1, &[])]), false, None),
            Ok(ak::TreeUpdate {
                nodes: vec![(ak::NodeId(1), {
                    let mut node = ak::Node::new(ak::Role::Group);
                    node.set_label("g");
                    node.set_bounds(ak::Rect::default());
                    node
                })],
                tree: Some({
                    let mut info = ak::TreeInfo::new(ak::NodeId(1));
                    info.toolkit_name = Some("HyperTK".to_owned());
                    info.toolkit_version = Some("0.0.1".to_owned());
                    info
                }),
                tree_id: ak::TreeId::ROOT,
                focus: ak::NodeId(1),
            }),
            "a partial update with a root works on an empty tree"
        );
    }
}
