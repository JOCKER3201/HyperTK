//! HyperTK, no upstream counterpart: how brightness is written. Owner:
//! svc-hardware.
//!
//! Without root, the session's logind writes sysfs brightness for the
//! session's user: `org.freedesktop.login1.Session.SetBrightness(subsystem,
//! name, value)` (`backlight` or `leds`; the session must be active), as
//! `org.freedesktop.login1(5)` documents it. [`SessionBrightness`] resolves
//! the session the way `hypertk-svc-system`'s `Logind::connect` does (the id
//! given, else `GetSessionByPID(own pid)`, else
//! `/org/freedesktop/login1/session/auto`); this crate does not depend on
//! `hypertk-svc-system`. [`BrightnessWriter::Sysfs`] writes the
//! `brightness` file directly (a writable file: udev rules, tests). Both refuse
//! a subsystem other than `backlight` or `leds` and a device name that is
//! empty, `.`, `..` or has a `/` ([`Error::Invalid`], before anything is
//! written or sent).

use std::fmt;
use std::path::PathBuf;

use hypertk_dbus::Bus;
use hypertk_dbus::zvariant::OwnedObjectPath;

use crate::error::Error;
use crate::roots::Roots;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const AUTO_SESSION: &str = "/org/freedesktop/login1/session/auto";

/// The subsystems `SetBrightness` accepts.
const SUBSYSTEMS: [&str; 2] = ["backlight", "leds"];

/// logind's `SetBrightness` for one session. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct SessionBrightness {
    bus: Bus,
    session_path: String,
}

impl fmt::Debug for SessionBrightness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionBrightness")
            .field("session_path", &self.session_path)
            .finish()
    }
}

impl SessionBrightness {
    /// Resolves the session on `system` (module docs).
    pub async fn connect(system: &Bus, session: Option<&str>) -> Result<SessionBrightness, Error> {
        if let Some(id) = session
            && let Ok(path) = object_path(system, "GetSession", &(id,)).await
        {
            return Ok(SessionBrightness::new(system, path));
        }
        if let Ok(path) = object_path(system, "GetSessionByPID", &(std::process::id(),)).await {
            return Ok(SessionBrightness::new(system, path));
        }
        // The `auto` path is logind's alias for the caller's session; ask
        // for a property so that a manager without a session is an error
        // here (the last attempt's), not at the first write.
        system
            .call(
                LOGIND,
                AUTO_SESSION,
                "org.freedesktop.DBus.Properties",
                "Get",
                &(SESSION, "Id"),
            )
            .await?;
        Ok(SessionBrightness::new(system, AUTO_SESSION.to_owned()))
    }

    fn new(bus: &Bus, session_path: String) -> SessionBrightness {
        SessionBrightness {
            bus: bus.clone(),
            session_path,
        }
    }

    /// The session's object path.
    pub fn session_path(&self) -> &str {
        &self.session_path
    }

    /// `SetBrightness(subsystem, name, value)`.
    pub async fn set(&self, subsystem: &str, name: &str, value: u32) -> Result<(), Error> {
        self.bus
            .call(
                LOGIND,
                &self.session_path,
                SESSION,
                "SetBrightness",
                &(subsystem, name, value),
            )
            .await?;
        Ok(())
    }
}

/// A manager method that answers an object path.
async fn object_path<B>(system: &Bus, method: &str, body: &B) -> Result<String, Error>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    let reply = system
        .call(LOGIND, MANAGER_PATH, MANAGER, method, body)
        .await?;
    let path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(hypertk_dbus::Error::from)?;
    Ok(path.as_str().to_owned())
}

/// Where brightness writes go.
#[derive(Clone, Debug)]
pub enum BrightnessWriter {
    /// Through logind.
    Logind(SessionBrightness),
    /// `<sys>/class/<subsystem>/<name>/brightness` directly.
    Sysfs(Roots),
}

impl BrightnessWriter {
    /// Writes `value` for the device `name` of `subsystem` (`backlight`,
    /// `leds`).
    pub async fn write(&self, subsystem: &str, name: &str, value: u32) -> Result<(), Error> {
        if !SUBSYSTEMS.contains(&subsystem) {
            return Err(Error::Invalid(format!(
                "brightness subsystem {subsystem:?} (backlight or leds)"
            )));
        }
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(Error::Invalid(format!("device name {name:?}")));
        }
        match self {
            BrightnessWriter::Logind(session) => session.set(subsystem, name, value).await,
            BrightnessWriter::Sysfs(roots) => {
                let path: PathBuf = roots.class(subsystem).join(name).join("brightness");
                std::fs::write(&path, value.to_string())?;
                Ok(())
            }
        }
    }
}
