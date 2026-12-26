//! HyperTK, no upstream counterpart: the node description the toolkit hands
//! to the accessibility tree.
//!
//! These types are HyperTK's own (stable for the toolkit, independent of
//! accesskit's evolving API); [`crate::Adapter`] maps them to `accesskit`
//! nodes. The mapping is part of the contract (`docs/api/hypertk-a11y.md`,
//! "Mapping").

use std::ops::BitOr;

use hypertk_core::geom::Rect;

/// A node's identity within one window's tree: the toolkit uses its items'
/// ids (`hypertk::ItemId`), never reused in a process. The window's root
/// node is chosen by the toolkit (its root item's id). Ids with the top bit
/// set are reserved for nodes this crate adds itself (text runs).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct NodeId(pub u64);

impl NodeId {
    /// The bit reserved for nodes the adapter creates.
    pub const RESERVED_BIT: u64 = 1 << 63;
}

/// What a node is (the roles hyper-shell uses, and those its elements
/// derive). Mapped to `accesskit::Role` of the same name unless noted.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Role {
    /// Nothing specific (`accesskit::Role::Unknown`); such nodes without a
    /// name are not exported (the toolkit folds them away).
    #[default]
    Unknown,
    /// A window (the root of each tree).
    Window,
    /// A group of controls (`GenericContainer` when unnamed, `Group` when
    /// named).
    Group,
    /// Static text (`accesskit::Role::Label`).
    Label,
    /// A heading (with [`NodeDesc::level`]).
    Heading,
    /// A button.
    Button,
    /// A button with an on/off state (`accesskit::Role::Button` with
    /// toggled state).
    ToggleButton,
    /// A check box.
    CheckBox,
    /// A radio button.
    RadioButton,
    /// A switch.
    Switch,
    /// A slider (with [`NodeDesc::numeric`]).
    Slider,
    /// A spin box (`accesskit::Role::SpinButton`).
    SpinButton,
    /// A progress bar (`accesskit::Role::ProgressIndicator`).
    ProgressIndicator,
    /// A single-line text field.
    TextInput,
    /// A password field (`accesskit::Role::PasswordInput`; its value is
    /// never exported).
    PasswordInput,
    /// A multi-line text field.
    MultilineTextInput,
    /// An image (QML `Accessible.Graphic`).
    Image,
    /// A link.
    Link,
    /// A list.
    List,
    /// An item of a list (with [`NodeDesc::position_in_set`]).
    ListItem,
    /// A grid.
    Grid,
    /// A cell of a grid (`accesskit::Role::Cell`).
    GridCell,
    /// A scrollable area (`accesskit::Role::ScrollView`).
    ScrollView,
    /// A list of tabs (QML `PageTabList`).
    TabList,
    /// A tab (QML `PageTab`).
    Tab,
    /// The panel of a tab.
    TabPanel,
    /// A menu.
    Menu,
    /// A menu item.
    MenuItem,
    /// A dialog.
    Dialog,
    /// An alert dialog.
    AlertDialog,
    /// An alert (a notification).
    Alert,
    /// A tooltip.
    Tooltip,
    /// A separator (`accesskit::Role::Splitter`: accesskit 0.25 has no
    /// separator role).
    Separator,
    /// A pane (`accesskit::Role::Pane`).
    Pane,
    /// A status line.
    Status,
}

/// A set of states. The toolkit sets everything except `FOCUSED`, which
/// the adapter derives from [`TreeUpdate::focus`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct States(pub u32);

impl States {
    /// No state.
    pub const NONE: States = States(0);
    /// Has a checked state (with `CHECKED`/`MIXED`: toggled true/mixed,
    /// without them: toggled false).
    pub const CHECKABLE: States = States(1 << 0);
    /// Checked.
    pub const CHECKED: States = States(1 << 1);
    /// Partly checked.
    pub const MIXED: States = States(1 << 2);
    /// Can be selected (with `SELECTED` or not: `set_selected(bool)`).
    pub const SELECTABLE: States = States(1 << 3);
    /// Selected.
    pub const SELECTED: States = States(1 << 4);
    /// Can expand (with `EXPANDED` or not: `set_expanded(bool)`).
    pub const EXPANDABLE: States = States(1 << 5);
    /// Expanded.
    pub const EXPANDED: States = States(1 << 6);
    /// Disabled (the item or an ancestor is not enabled).
    pub const DISABLED: States = States(1 << 7);
    /// Can take keyboard focus (maps to supporting `Action::Focus`).
    pub const FOCUSABLE: States = States(1 << 8);
    /// Read-only text.
    pub const READ_ONLY: States = States(1 << 9);
    /// Pressed (toggle buttons; maps to toggled true with role
    /// `ToggleButton`).
    pub const PRESSED: States = States(1 << 10);
    /// Hidden from assistive technologies but kept in the tree.
    pub const HIDDEN: States = States(1 << 11);
    /// Busy.
    pub const BUSY: States = States(1 << 12);
    /// Modal (dialogs).
    pub const MODAL: States = States(1 << 13);
    /// Required input.
    pub const REQUIRED: States = States(1 << 14);
    /// Invalid input.
    pub const INVALID: States = States(1 << 15);
    /// A list or grid that allows several selected items.
    pub const MULTISELECTABLE: States = States(1 << 16);

    /// Whether every state of `other` is set.
    pub const fn contains(self, other: States) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for States {
    type Output = States;
    fn bitor(self, rhs: States) -> States {
        States(self.0 | rhs.0)
    }
}

/// The actions a node supports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Actions(pub u32);

impl Actions {
    /// None.
    pub const NONE: Actions = Actions(0);
    /// Activate (press a button, toggle a check box).
    pub const CLICK: Actions = Actions(1 << 0);
    /// Take keyboard focus.
    pub const FOCUS: Actions = Actions(1 << 1);
    /// Increase the value.
    pub const INCREMENT: Actions = Actions(1 << 2);
    /// Decrease the value.
    pub const DECREMENT: Actions = Actions(1 << 3);
    /// Expand.
    pub const EXPAND: Actions = Actions(1 << 4);
    /// Collapse.
    pub const COLLAPSE: Actions = Actions(1 << 5);
    /// Scroll up by a page.
    pub const SCROLL_UP: Actions = Actions(1 << 6);
    /// Scroll down by a page.
    pub const SCROLL_DOWN: Actions = Actions(1 << 7);
    /// Scroll left by a page.
    pub const SCROLL_LEFT: Actions = Actions(1 << 8);
    /// Scroll right by a page.
    pub const SCROLL_RIGHT: Actions = Actions(1 << 9);
    /// Scroll the node into view.
    pub const SCROLL_INTO_VIEW: Actions = Actions(1 << 10);
    /// Set the value (text or number).
    pub const SET_VALUE: Actions = Actions(1 << 11);
    /// Set the text selection.
    pub const SET_TEXT_SELECTION: Actions = Actions(1 << 12);
    /// Replace the selected text.
    pub const REPLACE_SELECTED_TEXT: Actions = Actions(1 << 13);
    /// Show the context menu.
    pub const SHOW_CONTEXT_MENU: Actions = Actions(1 << 14);

    /// Whether every action of `other` is supported.
    pub const fn contains(self, other: Actions) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Actions {
    type Output = Actions;
    fn bitor(self, rhs: Actions) -> Actions {
        Actions(self.0 | rhs.0)
    }
}

/// A numeric value (sliders, spin boxes, progress).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct NumericValue {
    /// The value.
    pub value: f64,
    /// The minimum.
    pub min: Option<f64>,
    /// The maximum.
    pub max: Option<f64>,
    /// The step of increments.
    pub step: Option<f64>,
}

/// A text selection: byte offsets into [`TextContent::text`] at grapheme
/// boundaries; `anchor == focus` is a caret.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct TextSelection {
    /// Where the selection started.
    pub anchor: usize,
    /// Where the caret is.
    pub focus: usize,
}

/// The editable text of a text field. The adapter exports it as one
/// `accesskit::Role::TextRun` child (id `node | NodeId::RESERVED_BIT`) with
/// the grapheme lengths it computes, so that screen readers can follow the
/// caret; password fields export neither the text nor the run.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TextContent {
    /// The text.
    pub text: String,
    /// The selection or caret, when the field has focus.
    pub selection: Option<TextSelection>,
}

/// Orientation (lists, sliders, separators).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Orientation {
    /// Horizontal.
    Horizontal,
    /// Vertical.
    Vertical,
}

/// One node as the toolkit describes it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct NodeDesc {
    /// The role.
    pub role: Role,
    /// The accessible name (QML `Accessible.name`).
    pub name: String,
    /// The description (QML `Accessible.description`).
    pub description: String,
    /// A textual value (not for password fields).
    pub value: Option<String>,
    /// Placeholder text of an empty field.
    pub placeholder: Option<String>,
    /// A numeric value.
    pub numeric: Option<NumericValue>,
    /// Editable text with its selection (text fields).
    pub text: Option<TextContent>,
    /// States.
    pub states: States,
    /// Supported actions.
    pub actions: Actions,
    /// The bounds in the window's logical pixels (y down).
    pub bounds: Rect,
    /// The exported children, in reading order.
    pub children: Vec<NodeId>,
    /// Orientation.
    pub orientation: Option<Orientation>,
    /// The level of a heading (1 to 6).
    pub level: Option<u32>,
    /// (position starting at 1, set size) of a list item or tab.
    pub position_in_set: Option<(usize, usize)>,
}

/// A change to one window's tree, in `accesskit::TreeUpdate`'s terms: every
/// node in `nodes` replaces the node of that id entirely; a node removed
/// from its parent's `children` is removed with its subtree; every listed
/// node is the root or a child of a node in the tree or in the update.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TreeUpdate {
    /// New or changed nodes.
    pub nodes: Vec<(NodeId, NodeDesc)>,
    /// The root (the window node); required in the first update after
    /// activation (then `nodes` must hold the whole tree), optional later.
    pub root: Option<NodeId>,
    /// The node with keyboard focus (the root when none), in every update.
    pub focus: NodeId,
}

/// What an assistive technology asks a node to do.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// Activate.
    Click,
    /// Take keyboard focus.
    Focus,
    /// Give up keyboard focus.
    Blur,
    /// Increase the value by a step.
    Increment,
    /// Decrease the value by a step.
    Decrement,
    /// Expand.
    Expand,
    /// Collapse.
    Collapse,
    /// Scroll up by a page.
    ScrollUp,
    /// Scroll down by a page.
    ScrollDown,
    /// Scroll left by a page.
    ScrollLeft,
    /// Scroll right by a page.
    ScrollRight,
    /// Scroll so the node is visible.
    ScrollIntoView,
    /// Set the textual value.
    SetValue(String),
    /// Set the numeric value.
    SetNumericValue(f64),
    /// Set the selection (offsets as in [`TextSelection`]).
    SetTextSelection(TextSelection),
    /// Replace the selected text.
    ReplaceSelectedText(String),
    /// Show the context menu.
    ShowContextMenu,
}

/// An action request for a node (delivered on the event loop's thread).
#[derive(Clone, PartialEq, Debug)]
pub struct ActionRequest {
    /// The node (never a reserved text-run id: requests on a text run are
    /// redirected to its field).
    pub target: NodeId,
    /// The action.
    pub action: Action,
}
