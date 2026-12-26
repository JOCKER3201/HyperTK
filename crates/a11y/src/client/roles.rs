//! HyperTK, no upstream counterpart: which focused objects take text, from
//! their AT-SPI role, states and interfaces (the rules of `client`'s module
//! docs). Owner: atspi-focus.

use atspi::{Interface, InterfaceSet, Role, State, StateSet};

use super::FocusRole;

/// The QML runtime's name class of a role.
pub(crate) fn focus_role(role: Role) -> FocusRole {
    match role {
        Role::Entry => FocusRole::Entry,
        Role::PasswordText => FocusRole::PasswordText,
        Role::Terminal => FocusRole::Terminal,
        Role::Text => FocusRole::Text,
        Role::DocumentText
        | Role::Section
        | Role::DocumentWeb
        | Role::DocumentFrame
        | Role::DocumentEmail => FocusRole::DocumentText,
        Role::Paragraph => FocusRole::Paragraph,
        Role::SpinButton => FocusRole::SpinButton,
        Role::Editbar => FocusRole::Editbar,
        Role::Autocomplete => FocusRole::Autocomplete,
        Role::ComboBox => FocusRole::ComboBox,
        _ => FocusRole::Other,
    }
}

/// Roles that only ever hold editable text.
pub(crate) fn editable_by_role(role: Role) -> bool {
    matches!(
        role,
        Role::Entry
            | Role::PasswordText
            | Role::Terminal
            | Role::Editbar
            | Role::Autocomplete
            | Role::SpinButton
    )
}

/// Roles that hold text, editable only with the `Editable` state or the
/// `EditableText` interface.
pub(crate) fn editable_with_state(role: Role) -> bool {
    matches!(
        role,
        Role::Text
            | Role::DocumentText
            | Role::Paragraph
            | Role::Section
            | Role::DocumentWeb
            | Role::DocumentFrame
            | Role::DocumentEmail
            | Role::ComboBox
    )
}

/// Roles that take several lines when the states do not say.
pub(crate) fn multiline_by_role(role: Role) -> bool {
    matches!(
        role,
        Role::Text
            | Role::DocumentText
            | Role::Paragraph
            | Role::Terminal
            | Role::Section
            | Role::DocumentWeb
            | Role::DocumentFrame
            | Role::DocumentEmail
    )
}

/// Whether an object takes text.
pub(crate) fn is_editable(role: Role, states: StateSet, interfaces: InterfaceSet) -> bool {
    editable_by_role(role)
        || (editable_with_state(role)
            && (states.contains(State::Editable) || interfaces.contains(Interface::EditableText)))
}

/// Whether an object takes several lines.
pub(crate) fn is_multiline(role: Role, states: StateSet) -> bool {
    if states.contains(State::MultiLine) {
        return true;
    }
    if states.contains(State::SingleLine) {
        return false;
    }
    multiline_by_role(role)
}
