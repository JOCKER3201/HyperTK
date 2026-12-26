//! HyperTK, no upstream counterpart: reading what an AT-SPI object is, from
//! the accessibility bus (the "Focus" and "Caret" sections of `client`'s
//! module docs). Owner: atspi-focus.
//!
//! The answers of `GetRole`, `GetState`, `GetInterfaces` and
//! `GetApplication` are read raw and converted here: `atspi` 0.29's own
//! deserialisers fail the whole call on a role, state bit or interface name
//! it does not know, which would hide every object of a newer toolkit.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::application::ApplicationProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::text::TextProxy;
use atspi::{CoordType, Interface, InterfaceSet, Role, State, StateSet};
use futures_lite::future::zip;
use hypertk_core::geom::IRect;
use hypertk_dbus::{Bus, Error};
use zbus::names::BusName;
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedObjectPath;

use super::roles::{focus_role, is_editable, is_multiline};
use super::{Caret, FocusedObject};

/// The process IDs of the accessibility bus's connections, by unique name.
pub(super) type PidCache = Rc<RefCell<HashMap<String, u32>>>;

/// A proxy of `$type` for the object at `$sender`/`$path`, without property
/// caching (the objects come and go; nothing may watch them).
macro_rules! object_proxy {
    ($type:ty, $bus:expr, $sender:expr, $path:expr) => {
        <$type>::builder($bus.connection())
            .destination($sender.to_owned())?
            .path($path.to_owned())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?
    };
}

/// A rectangle `(x, y, width, height)` as the application served it; `None`
/// for a negative size.
fn rect((x, y, width, height): (i32, i32, i32, i32)) -> Option<IRect> {
    (width >= 0 && height >= 0).then(|| IRect::new(x, y, width, height))
}

/// The states of `GetState`'s `au` (two words); bits `atspi` does not know
/// are dropped.
pub(super) fn state_set(words: &[u32]) -> StateSet {
    let bits = words
        .iter()
        .take(2)
        .enumerate()
        .fold(0u64, |bits, (index, word)| {
            bits | (u64::from(*word) << (32 * index))
        });
    let mut set = StateSet::empty();
    for bit in 0..64 {
        let one = 1u64 << bit;
        if bits & one != 0
            && let Ok(single) = StateSet::from_bits(one)
        {
            for state in single {
                set.insert(state);
            }
        }
    }
    set
}

/// The interfaces `client` looks at, from `GetInterfaces`'s names; the
/// others are dropped.
pub(super) fn interface_set(names: &[String]) -> InterfaceSet {
    names
        .iter()
        .filter_map(|name| match name.as_str() {
            "org.a11y.atspi.Component" => Some(Interface::Component),
            "org.a11y.atspi.Text" => Some(Interface::Text),
            "org.a11y.atspi.EditableText" => Some(Interface::EditableText),
            _ => None,
        })
        .collect()
}

/// `GetConnectionUnixProcessID` of `sender` on the accessibility bus, cached;
/// 0 when the bus does not say.
async fn process_id(bus: &Bus, cache: &PidCache, sender: &str) -> u32 {
    if let Some(pid) = cache.borrow().get(sender) {
        return *pid;
    }
    let pid = async {
        let proxy = zbus::fdo::DBusProxy::new(bus.connection()).await?;
        let name = BusName::try_from(sender.to_owned())?;
        Ok::<u32, Error>(proxy.get_connection_unix_process_id(name).await?)
    }
    .await;
    match pid {
        Ok(pid) => {
            cache.borrow_mut().insert(sender.to_owned(), pid);
            pid
        }
        Err(error) => {
            log::debug!("the process of {sender} is unknown: {error}");
            0
        }
    }
}

/// The bus name `GetApplication`'s reference points at: its own, or the
/// focused object's `sender` when the reference has none (the QML runtime's
/// `if (appSender.isEmpty()) appSender = sender`).
fn application_sender<'a>(reference: &'a str, sender: &'a str) -> &'a str {
    if reference.is_empty() {
        sender
    } else {
        reference
    }
}

/// The application's accessible name and toolkit, of the object's
/// `GetApplication`; empty strings where unknown.
async fn application(
    accessible: &AccessibleProxy<'_>,
    bus: &Bus,
    sender: &str,
) -> (String, String) {
    let result = async {
        let (name, path): (String, OwnedObjectPath) =
            accessible.inner().call("GetApplication", &()).await?;
        let name = application_sender(&name, sender);
        let object = object_proxy!(AccessibleProxy, bus, name, path.as_str());
        let application = object_proxy!(ApplicationProxy, bus, name, path.as_str());
        let (title, toolkit) = zip(object.name(), application.toolkit_name()).await;
        Ok::<_, Error>((title.unwrap_or_default(), toolkit.unwrap_or_default()))
    }
    .await;
    result.unwrap_or_else(|error| {
        log::debug!("the application of an object is unknown: {error}");
        Default::default()
    })
}

/// `Component.GetExtents(SCREEN)`.
async fn extents(bus: &Bus, sender: &str, path: &str) -> Option<IRect> {
    let result = async {
        let component = object_proxy!(ComponentProxy, bus, sender, path);
        Ok::<_, Error>(component.get_extents(CoordType::Screen).await?)
    }
    .await;
    match result {
        Ok(extents) => rect(extents),
        Err(error) => {
            log::debug!("the extents of an object are unknown: {error}");
            None
        }
    }
}

/// The caret of the text at `sender`/`path`; `None` when `CaretOffset`
/// cannot be read.
pub(super) async fn read_caret(bus: &Bus, sender: &str, path: &str) -> Option<Caret> {
    let result = async {
        let text = object_proxy!(TextProxy, bus, sender, path);
        let offset = text.caret_offset().await?;
        let (screen, window) = zip(
            text.get_character_extents(offset, CoordType::Screen),
            text.get_character_extents(offset, CoordType::Window),
        )
        .await;
        Ok::<_, Error>(Caret {
            offset,
            screen: screen.ok().and_then(rect),
            window: window.ok().and_then(rect),
        })
    }
    .await;
    match result {
        Ok(caret) => Some(caret),
        Err(error) => {
            log::debug!("the caret of an object is unknown: {error}");
            None
        }
    }
}

/// Resolves the object at `sender`/`path`. With `require_focused`, `Ok(None)`
/// when its state does not have `focused` (the caret stand-in); the other
/// calls are not made then.
pub(super) async fn resolve(
    bus: &Bus,
    pids: &PidCache,
    sender: &str,
    path: &str,
    require_focused: bool,
) -> Result<Option<FocusedObject>, Error> {
    let accessible = object_proxy!(AccessibleProxy, bus, sender, path);
    let (role, (states, interfaces)) = zip(
        accessible.inner().call::<_, _, u32>("GetRole", &()),
        zip(
            accessible.inner().call::<_, _, Vec<u32>>("GetState", &()),
            accessible
                .inner()
                .call::<_, _, Vec<String>>("GetInterfaces", &()),
        ),
    )
    .await;
    let atspi_role = role?;
    let states = state_set(&states?);
    let interfaces = interface_set(&interfaces?);
    if require_focused && !states.contains(State::Focused) {
        return Ok(None);
    }
    let role = Role::try_from(atspi_role).unwrap_or(Role::Invalid);
    let has_component = interfaces.contains(Interface::Component);
    let has_text = interfaces.contains(Interface::Text);
    let ((pid, (application, toolkit)), (extents, caret)) = zip(
        zip(
            process_id(bus, pids, sender),
            application(&accessible, bus, sender),
        ),
        zip(
            async {
                if has_component {
                    extents(bus, sender, path).await
                } else {
                    None
                }
            },
            async {
                if has_text {
                    read_caret(bus, sender, path).await
                } else {
                    None
                }
            },
        ),
    )
    .await;
    Ok(Some(FocusedObject {
        sender: sender.to_owned(),
        path: path.to_owned(),
        atspi_role,
        role: focus_role(role),
        editable: is_editable(role, states, interfaces),
        password: role == Role::PasswordText,
        multiline: is_multiline(role, states),
        application,
        toolkit,
        pid,
        extents,
        caret,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_combine_two_words_and_drop_unknown_bits() {
        let focused = State::Focused as u64;
        let editable = State::Editable as u64;
        let words = [
            ((focused | editable) & 0xffff_ffff) as u32,
            (((focused | editable) >> 32) as u32) | 0x8000_0000,
        ];
        let set = state_set(&words);
        assert!(set.contains(State::Focused));
        assert!(set.contains(State::Editable));
        assert!(!set.contains(State::Visible));
    }

    #[test]
    fn interfaces_keep_the_three_that_matter() {
        let set = interface_set(&[
            "org.a11y.atspi.Text".to_owned(),
            "org.a11y.atspi.EditableText".to_owned(),
            "org.example.Unknown".to_owned(),
        ]);
        assert!(set.contains(Interface::Text));
        assert!(set.contains(Interface::EditableText));
        assert!(!set.contains(Interface::Component));
    }

    #[test]
    fn an_empty_application_reference_falls_back_to_the_sender() {
        assert_eq!(application_sender("", ":1.7"), ":1.7");
        assert_eq!(application_sender(":1.9", ":1.7"), ":1.9");
    }

    #[test]
    fn negative_sizes_are_no_rectangle() {
        assert_eq!(rect((1, 2, 3, 4)), Some(IRect::new(1, 2, 3, 4)));
        assert_eq!(rect((-5, -6, 0, 0)), Some(IRect::new(-5, -6, 0, 0)));
        assert_eq!(rect((1, 2, -1, 4)), None);
        assert_eq!(rect((1, 2, 3, -1)), None);
    }
}
