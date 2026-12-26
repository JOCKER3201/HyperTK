//! HyperTK, no upstream counterpart: accessibility semantics of items (QML's
//! `Accessible` attached properties). Group B (tk-interaction).
//!
//! Every item can carry semantics; elements derive defaults
//! (`ItemContent::semantics`: `Text` → `Label` named by its text,
//! `TextInput` → `TextInput`/`PasswordInput` with its text and selection,
//! `Image` → `Image` when named, `Flickable` → `ScrollView` with the scroll
//! actions, `ListView` → `List`, ...); what the user sets through
//! [`Item::accessible`] wins field by field (a non-empty name, a role other
//! than `Unknown`, set states and actions are added).
//!
//! The exported tree of a window (`crate::accessibility`): the window node
//! (role `Window`, named by the window's title or namespace) with the
//! content item's exported descendants; an item is exported when it is
//! effectively visible, not `ignored`, and has a role other than
//! `Unknown` or a non-empty name; the exported children of an item are
//! its nearest exported descendants in paint order. `DISABLED` comes from
//! `effective_enabled`, `FOCUSABLE` from `active_focus_on_tab` or a
//! focusable element, the focus from the window's active focus item;
//! bounds are `Item::window_bounds`.
//!
//! Action requests: `Click` emits [`Accessible::activated`] when it has
//! handlers, else emits `tapped` (count 1, `Button::Primary`, device
//! `Mouse`, at the item's centre) of the item's first enabled
//! `TapHandler`; `Focus` calls `force_active_focus`; `ScrollUp`/`Down`/
//! `Left`/`Right` scroll the nearest `Flickable` ancestor (or the item) by
//! its viewport size minus 10 %; `ScrollIntoView` scrolls every flickable
//! ancestor so the item is visible; `Increment`, `Decrement`, `SetValue`,
//! `SetNumericValue`, `Expand`, `Collapse`, `ShowContextMenu` emit
//! [`Accessible::action`]; `SetTextSelection`/`ReplaceSelectedText` go to a
//! `TextInput` (group D connects to `Accessible::action`).

use std::cell::OnceCell;

use hypertk_a11y::{Action, Actions, NumericValue, Role, States, TextContent};

use crate::item::Item;
use crate::reactive::{Prop, Signal, untracked};

/// What an element derives (and what the bridge merges with the user's
/// [`Accessible`] props).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Semantics {
    /// Role.
    pub role: Role,
    /// Name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Textual value.
    pub value: Option<String>,
    /// Placeholder.
    pub placeholder: Option<String>,
    /// Numeric value.
    pub numeric: Option<NumericValue>,
    /// Editable text with selection.
    pub text: Option<TextContent>,
    /// States.
    pub states: States,
    /// Actions.
    pub actions: Actions,
}

/// The accessibility props of an item (QML `Accessible.*`), created on
/// first use. Cheap to clone.
#[derive(Clone)]
pub struct Accessible {
    /// QML `Accessible.role` (default `Unknown`: the element's).
    pub role: Prop<Role>,
    /// QML `Accessible.name`.
    pub name: Prop<String>,
    /// QML `Accessible.description`.
    pub description: Prop<String>,
    /// Extra states (QML `Accessible.checkable`, `checked`, `selected`,
    /// ... as `States` bits).
    pub states: Prop<States>,
    /// Extra actions.
    pub actions: Prop<Actions>,
    /// A textual value.
    pub value: Prop<Option<String>>,
    /// A numeric value.
    pub numeric: Prop<Option<NumericValue>>,
    /// Hide the item and its subtree from assistive technologies
    /// (QML `Accessible.ignored`).
    pub ignored: Prop<bool>,
    /// `Click` requested (QML `Accessible.pressAction`).
    pub activated: Signal<()>,
    /// Every other action request.
    pub action: Signal<Action>,
}

impl Item {
    /// The item's accessibility props.
    pub fn accessible(&self) -> Accessible {
        self.accessible
            .props
            .get_or_init(|| {
                untracked(|| Accessible {
                    role: Prop::new(Role::Unknown),
                    name: Prop::new(String::new()),
                    description: Prop::new(String::new()),
                    states: Prop::new(States::NONE),
                    actions: Prop::new(Actions::NONE),
                    value: Prop::new(None),
                    numeric: Prop::new(None),
                    ignored: Prop::new(false),
                    activated: Signal::new(),
                    action: Signal::new(),
                })
            })
            .clone()
    }
}

/// A delegate's place in its view: (role, index, count), set by the views.
pub(crate) type SetPosition = Option<(Role, usize, usize)>;

/// Group B's per-item accessibility state (in `ItemData`, created with
/// `Default` by group A).
#[derive(Default)]
pub(crate) struct ItemAccessible {
    pub(crate) props: OnceCell<Accessible>,
    /// The place of a view's delegate (`ListItem`/`GridCell` defaults).
    pub(crate) set_position: OnceCell<Prop<SetPosition>>,
}

impl ItemAccessible {
    /// The delegate position prop (created on first use).
    pub(crate) fn set_position(&self) -> &Prop<SetPosition> {
        self.set_position
            .get_or_init(|| untracked(|| Prop::new(None)))
    }
}

/// The semantics of `item`: the element's defaults merged with the user's
/// [`Accessible`] props, field by field (tracked).
pub(crate) fn merged(item: &Item) -> Semantics {
    let mut semantics = Semantics::default();
    if let Some(content) = item.content() {
        content.semantics(item, &mut semantics);
    }
    if semantics.role == Role::Unknown
        && let Some(position) = item.accessible.set_position.get()
        && let Some((role, _, _)) = position.get()
    {
        semantics.role = role;
    }
    if let Some(props) = item.accessible.props.get() {
        let role = props.role.get();
        if role != Role::Unknown {
            semantics.role = role;
        }
        let name = props.name.get();
        if !name.is_empty() {
            semantics.name = name;
        }
        let description = props.description.get();
        if !description.is_empty() {
            semantics.description = description;
        }
        semantics.states = semantics.states | props.states.get();
        semantics.actions = semantics.actions | props.actions.get();
        if let Some(value) = props.value.get() {
            semantics.value = Some(value);
        }
        if let Some(numeric) = props.numeric.get() {
            semantics.numeric = Some(numeric);
        }
    }
    semantics
}
