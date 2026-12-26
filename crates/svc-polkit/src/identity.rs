//! HyperTK, no upstream counterpart: polkit's identities and subjects, the
//! `(sa{sv})` structs of `org.freedesktop.PolicyKit1.Authority.xml`
//! (`Identity`: kind `unix-user` with `uid` (`u`), `unix-group` with `gid`
//! (`u`), `unix-netgroup` with `name` (`s`); `Subject`: kind `unix-session`
//! with `session-id` (`s`), `unix-process` with `pidfd`/`pid`, `start-time`,
//! `uid`, `system-bus-name` with `name`).

use std::collections::BTreeMap;
use std::ffi::CStr;

use hypertk_dbus::zvariant::{OwnedValue, Value};

/// An identity polkit offers for authentication.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    /// `unix-user`; `name` from the user database (`getpwuid_r`), `None`
    /// when the uid has no entry.
    UnixUser {
        /// The numeric user id.
        uid: u32,
        /// The user's name from the user database.
        name: Option<String>,
    },
    /// `unix-group`; `name` from the group database (`getgrgid_r`).
    UnixGroup {
        /// The numeric group id.
        gid: u32,
        /// The group's name from the group database.
        name: Option<String>,
    },
    /// `unix-netgroup`.
    UnixNetgroup {
        /// The netgroup's name.
        name: String,
    },
    /// Any other kind, with its details' keys (values not kept).
    Other {
        /// The identity's kind (for example `unix-user`).
        kind: String,
    },
}

impl Identity {
    /// From the D-Bus struct; the names are looked up here. Wrong value
    /// types make `Other`.
    pub fn from_dbus(kind: &str, details: &BTreeMap<String, OwnedValue>) -> Identity {
        let number = |key: &str| details.get(key).and_then(|value| u32::try_from(value).ok());
        let text = |key: &str| {
            details
                .get(key)
                .and_then(|value| <&str>::try_from(value).ok())
                .map(str::to_owned)
        };
        let other = || Identity::Other {
            kind: kind.to_owned(),
        };
        match kind {
            "unix-user" => match number("uid") {
                Some(uid) => Identity::UnixUser {
                    uid,
                    name: user_name(uid),
                },
                None => other(),
            },
            "unix-group" => match number("gid") {
                Some(gid) => Identity::UnixGroup {
                    gid,
                    name: group_name(gid),
                },
                None => other(),
            },
            "unix-netgroup" => match text("name") {
                Some(name) => Identity::UnixNetgroup { name },
                None => other(),
            },
            _ => other(),
        }
    }

    /// The D-Bus struct (`("unix-user", {"uid": <u>})`, ...); `Other`
    /// gives its kind with empty details.
    pub fn to_dbus(&self) -> (String, BTreeMap<String, OwnedValue>) {
        let mut details = BTreeMap::new();
        let kind = match self {
            Identity::UnixUser { uid, .. } => {
                details.insert(String::from("uid"), value(Value::from(*uid)));
                "unix-user"
            }
            Identity::UnixGroup { gid, .. } => {
                details.insert(String::from("gid"), value(Value::from(*gid)));
                "unix-group"
            }
            Identity::UnixNetgroup { name } => {
                details.insert(String::from("name"), value(Value::from(name.as_str())));
                "unix-netgroup"
            }
            Identity::Other { kind } => kind.as_str(),
        };
        (kind.to_owned(), details)
    }

    /// The user name the helper is started with (`unix-user` with a name
    /// only).
    pub fn user_name(&self) -> Option<&str> {
        match self {
            Identity::UnixUser { name, .. } => name.as_deref(),
            _ => None,
        }
    }

    /// A label for the dialog: the user or group name, else `uid N` /
    /// `gid N`, the netgroup name, or the kind.
    pub fn label(&self) -> String {
        match self {
            Identity::UnixUser {
                name: Some(name), ..
            }
            | Identity::UnixGroup {
                name: Some(name), ..
            } => name.clone(),
            Identity::UnixUser { uid, name: None } => format!("uid {uid}"),
            Identity::UnixGroup { gid, name: None } => format!("gid {gid}"),
            Identity::UnixNetgroup { name } => name.clone(),
            Identity::Other { kind } => kind.clone(),
        }
    }
}

/// A plain value (a number or a string) as an `OwnedValue`.
fn value(value: Value<'_>) -> OwnedValue {
    // Only values without file descriptors are built here, and those
    // always convert.
    OwnedValue::try_from(value).unwrap_or_else(|_| OwnedValue::from(0u32))
}

/// The subject an agent registers for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// `("unix-session", {"session-id": <s>})`.
    UnixSession {
        /// The login session's id (`XDG_SESSION_ID`).
        session_id: String,
    },
}

impl Subject {
    /// The D-Bus struct.
    pub fn to_dbus(&self) -> (String, BTreeMap<String, OwnedValue>) {
        match self {
            Subject::UnixSession { session_id } => (
                String::from("unix-session"),
                BTreeMap::from([(
                    String::from("session-id"),
                    value(Value::from(session_id.as_str())),
                )]),
            ),
        }
    }
}

/// How large the lookup buffers start and may grow.
const BUFFER_START: usize = 1024;
const BUFFER_LIMIT: usize = 1 << 20;

#[allow(unsafe_code)]
fn initial_buffer_size(parameter: libc::c_int) -> usize {
    // SAFETY: `sysconf` only reads a system limit.
    let size = unsafe { libc::sysconf(parameter) };
    usize::try_from(size)
        .ok()
        .filter(|&size| size > 0)
        .unwrap_or(BUFFER_START)
}

/// The name of a uid in the user database.
#[allow(unsafe_code)]
fn user_name(uid: u32) -> Option<String> {
    let mut size = initial_buffer_size(libc::_SC_GETPW_R_SIZE_MAX);
    loop {
        let mut buffer = vec![0u8; size];
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `entry`, `buffer` and `found` outlive the call; the buffer
        // length is passed with the buffer; on success (`0` and a non-null
        // `found`) `entry` is initialised and its `pw_name` points into
        // `buffer`, which is alive while the name is copied.
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE && size < BUFFER_LIMIT {
            size *= 2;
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: see above; `pw_name` is a NUL-terminated string in `buffer`.
        let name = unsafe { CStr::from_ptr((*found).pw_name) };
        return Some(name.to_string_lossy().into_owned());
    }
}

/// The name of a gid in the group database.
#[allow(unsafe_code)]
fn group_name(gid: u32) -> Option<String> {
    let mut size = initial_buffer_size(libc::_SC_GETGR_R_SIZE_MAX);
    loop {
        let mut buffer = vec![0u8; size];
        let mut entry = std::mem::MaybeUninit::<libc::group>::uninit();
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: as in `user_name`, for `getgrgid_r` and `gr_name`.
        let status = unsafe {
            libc::getgrgid_r(
                gid,
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE && size < BUFFER_LIMIT {
            size *= 2;
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: see above; `gr_name` is a NUL-terminated string in `buffer`.
        let name = unsafe { CStr::from_ptr((*found).gr_name) };
        return Some(name.to_string_lossy().into_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(pairs: Vec<(&str, Value<'static>)>) -> BTreeMap<String, OwnedValue> {
        pairs
            .into_iter()
            .map(|(key, v)| (key.to_owned(), value(v)))
            .collect()
    }

    #[test]
    fn a_user_without_an_entry_has_no_name() {
        // The highest uid is the "nobody" convention's opposite: no entry.
        let identity = Identity::from_dbus(
            "unix-user",
            &details(vec![("uid", Value::from(4_294_967_294u32))]),
        );
        assert_eq!(
            identity,
            Identity::UnixUser {
                uid: 4_294_967_294,
                name: None
            }
        );
        assert_eq!(identity.label(), "uid 4294967294");
        assert_eq!(identity.user_name(), None);
    }

    #[test]
    fn the_names_come_from_the_databases() {
        // uid 0 and gid 0 exist on every system: uid 0 is `root` everywhere,
        // the group's name differs (`root`, `wheel`), so it is not asserted.
        let root = Identity::from_dbus("unix-user", &details(vec![("uid", Value::from(0u32))]));
        assert!(
            matches!(
                &root,
                Identity::UnixUser {
                    uid: 0,
                    name: Some(_)
                }
            ),
            "{root:?}"
        );
        assert_eq!(root.user_name(), Some("root"));
        let group = Identity::from_dbus("unix-group", &details(vec![("gid", Value::from(0u32))]));
        assert!(
            matches!(
                &group,
                Identity::UnixGroup {
                    gid: 0,
                    name: Some(_)
                }
            ),
            "{group:?}"
        );
    }

    #[test]
    fn wrong_value_types_make_other() {
        let wrong = Identity::from_dbus("unix-user", &details(vec![("uid", Value::from("root"))]));
        assert_eq!(
            wrong,
            Identity::Other {
                kind: String::from("unix-user")
            }
        );
        let missing = Identity::from_dbus("unix-group", &BTreeMap::new());
        assert!(matches!(missing, Identity::Other { .. }));
        let unknown = Identity::from_dbus("unix-robot", &BTreeMap::new());
        assert_eq!(unknown.label(), "unix-robot");
    }

    #[test]
    fn netgroups_and_the_struct_round_trip() {
        let netgroup = Identity::from_dbus(
            "unix-netgroup",
            &details(vec![("name", Value::from("staff"))]),
        );
        assert_eq!(
            netgroup,
            Identity::UnixNetgroup {
                name: String::from("staff")
            }
        );
        assert_eq!(netgroup.label(), "staff");
        let (kind, map) = netgroup.to_dbus();
        assert_eq!(Identity::from_dbus(&kind, &map), netgroup);

        let user = Identity::UnixUser {
            uid: 4_294_967_294,
            name: None,
        };
        let (kind, map) = user.to_dbus();
        assert_eq!(kind, "unix-user");
        assert_eq!(u32::try_from(&map["uid"]).unwrap(), 4_294_967_294);
        assert_eq!(Identity::from_dbus(&kind, &map), user);

        let (kind, map) = Identity::Other {
            kind: String::from("x"),
        }
        .to_dbus();
        assert_eq!((kind.as_str(), map.len()), ("x", 0));
    }

    #[test]
    fn a_session_subject_has_its_id() {
        let (kind, map) = Subject::UnixSession {
            session_id: String::from("c2"),
        }
        .to_dbus();
        assert_eq!(kind, "unix-session");
        assert_eq!(<&str>::try_from(&map["session-id"]).unwrap(), "c2");
    }
}
