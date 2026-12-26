//! HyperTK, no upstream counterpart: power profiles over D-Bus
//! (power-profiles-daemon's interface: `org.freedesktop.UPower.PowerProfiles`
//! at `/org/freedesktop/UPower/PowerProfiles`, the older
//! `net.hadess.PowerProfiles` at `/net/hadess/PowerProfiles` as the
//! fallback), written from its documented interface (the properties
//! `ActiveProfile` (rw), `Profiles` (`aa{sv}`: `Profile`, `Driver`,
//! `PlatformDriver`, `CpuDriver`), `PerformanceDegraded`, `Actions`; the
//! methods `HoldProfile(profile, reason, application_id) → u` and
//! `ReleaseProfile(u)`). Owner: svc-system-power.
//!
//! The service follows whichever name has an owner, the new one first
//! (the shell's `BatterySaverTile` tries the same two names); neither:
//! [`PowerProfiles::is_available`] false (the tile is not offered).
//!
//! - The first choice waits for the first answers of both names (at most
//!   5 s), so the new name wins when both are there at the start.
//! - [`PowerProfilesChange::Available`]`(true)` comes once the properties of
//!   the daemon in use are loaded. When the daemon in use loses its owner,
//!   `Available(false)` comes at once and, if the other name has an owner,
//!   `Available(true)` again after it was loaded. When the new name appears
//!   while the old one is in use, the service switches without going
//!   unavailable and reports [`PowerProfilesChange::Properties`].
//! - A [`ProfileHold`] dropped on a thread with an event loop calls
//!   `ReleaseProfile` (the call is not awaited) on the daemon instance that
//!   gave the cookie (its unique name: a restarted daemon counts its
//!   cookies again and dropped the old holds); without a loop the daemon
//!   releases the hold when the connection closes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Subscription, Task, sleep, spawn_local};
use hypertk_dbus::zvariant::OwnedValue;
use hypertk_dbus::{Bus, Error, NameWatch, PropertyCache};

use crate::logind::shared::{Callbacks, wait_loaded};

/// Where one of the two interfaces lives (its interface name is its bus
/// name).
struct Target {
    name: &'static str,
    path: &'static str,
}

/// The current interface; wins when both names have owners.
const CURRENT: Target = Target {
    name: "org.freedesktop.UPower.PowerProfiles",
    path: "/org/freedesktop/UPower/PowerProfiles",
};
/// The older interface of power-profiles-daemon.
const LEGACY: Target = Target {
    name: "net.hadess.PowerProfiles",
    path: "/net/hadess/PowerProfiles",
};
/// How long the first answers of the two names and a load may take.
const LIMIT: Duration = Duration::from_secs(5);

/// A profile.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Profile {
    /// `power-saver`.
    PowerSaver,
    /// `balanced`.
    Balanced,
    /// `performance`.
    Performance,
    /// Anything else, as written.
    Other(String),
}

impl Profile {
    /// From the daemon's word.
    pub fn parse(text: &str) -> Profile {
        match text {
            "power-saver" => Profile::PowerSaver,
            "balanced" => Profile::Balanced,
            "performance" => Profile::Performance,
            other => Profile::Other(other.to_owned()),
        }
    }

    /// The daemon's word.
    pub fn as_str(&self) -> &str {
        match self {
            Profile::PowerSaver => "power-saver",
            Profile::Balanced => "balanced",
            Profile::Performance => "performance",
            Profile::Other(other) => other,
        }
    }
}

/// One entry of `Profiles`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProfileInfo {
    /// `Profile`.
    pub profile: Profile,
    /// `Driver`.
    pub driver: String,
    /// `PlatformDriver`, when given.
    pub platform_driver: Option<String>,
    /// `CpuDriver`, when given.
    pub cpu_driver: Option<String>,
}

/// What changed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PowerProfilesChange {
    /// The daemon appeared or went away.
    Available(bool),
    /// Properties changed.
    Properties,
}

/// A profile hold; dropping it calls `ReleaseProfile`. `!Send`.
pub struct ProfileHold {
    inner: HoldInner,
}

struct HoldInner {
    cookie: u32,
    bus: Bus,
    target: &'static Target,
    /// The unique name of the daemon that gave the cookie: a cookie means
    /// nothing to another instance (a restarted daemon counts again).
    owner: String,
}

impl Drop for HoldInner {
    fn drop(&mut self) {
        // Without a loop (a program that is shutting down) the daemon
        // releases the hold itself when our connection closes.
        if EventLoop::current().is_none() {
            return;
        }
        let (bus, target, cookie) = (self.bus.clone(), self.target, self.cookie);
        let owner = self.owner.clone();
        spawn_local(async move {
            let result = bus
                .call(
                    &owner,
                    target.path,
                    target.name,
                    "ReleaseProfile",
                    &(cookie,),
                )
                .await;
            if let Err(error) = result {
                log::debug!("ReleaseProfile({cookie}) failed: {error}");
            }
        })
        .detach();
    }
}

impl fmt::Debug for ProfileHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileHold")
            .field("cookie", &self.inner.cookie)
            .finish_non_exhaustive()
    }
}

impl ProfileHold {
    /// The cookie `HoldProfile` returned.
    pub fn cookie(&self) -> u32 {
        self.inner.cookie
    }
}

/// Power profiles. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct PowerProfiles {
    inner: Rc<ProfilesInner>,
}

struct ProfilesInner {
    bus: Bus,
    current: RefCell<Option<Live>>,
    available: Cell<bool>,
    /// Bumped by every selection; a load that finds a newer one stops.
    generation: Cell<u64>,
    callbacks: Rc<Callbacks<PowerProfilesChange>>,
    tasks: RefCell<Vec<Task<()>>>,
    keep: RefCell<Vec<(NameWatch, Subscription)>>,
}

/// The daemon in use.
struct Live {
    target: &'static Target,
    cache: PropertyCache,
    _forward: Subscription,
}

impl fmt::Debug for PowerProfiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerProfiles")
            .field("available", &self.inner.available.get())
            .field("bus_name", &self.bus_name())
            .finish_non_exhaustive()
    }
}

/// `Profiles` (`aa{sv}`).
fn parse_profiles(value: OwnedValue) -> Vec<ProfileInfo> {
    let Ok(entries) = Vec::<HashMap<String, OwnedValue>>::try_from(value) else {
        return Vec::new();
    };
    let mut profiles = Vec::new();
    for mut entry in entries {
        let mut text = |key: &str| {
            entry
                .remove(key)
                .and_then(|value| String::try_from(value).ok())
        };
        let Some(profile) = text("Profile") else {
            continue;
        };
        profiles.push(ProfileInfo {
            profile: Profile::parse(&profile),
            driver: text("Driver").unwrap_or_default(),
            platform_driver: text("PlatformDriver"),
            cpu_driver: text("CpuDriver"),
        });
    }
    profiles
}

impl PowerProfiles {
    /// Follows the daemon on `system`.
    pub fn new(system: &Bus) -> Result<PowerProfiles, Error> {
        let inner = Rc::new(ProfilesInner {
            bus: system.clone(),
            current: RefCell::new(None),
            available: Cell::new(false),
            generation: Cell::new(0),
            callbacks: Callbacks::new(),
            tasks: RefCell::new(Vec::new()),
            keep: RefCell::new(Vec::new()),
        });
        let task = spawn_local(ProfilesInner::start(Rc::downgrade(&inner)));
        inner.tasks.borrow_mut().push(task);
        Ok(PowerProfiles { inner })
    }

    /// Whether a daemon answers.
    pub fn is_available(&self) -> bool {
        self.inner.available.get()
    }

    /// The bus name in use.
    pub fn bus_name(&self) -> Option<String> {
        self.inner
            .current
            .borrow()
            .as_ref()
            .map(|live| live.target.name.to_owned())
    }

    fn property(&self, name: &str) -> Option<OwnedValue> {
        self.inner
            .current
            .borrow()
            .as_ref()
            .and_then(|live| live.cache.get(name))
    }

    /// `ActiveProfile`.
    pub fn active(&self) -> Option<Profile> {
        self.property("ActiveProfile")
            .and_then(|value| String::try_from(value).ok())
            .map(|text| Profile::parse(&text))
    }

    /// `Profiles`.
    pub fn profiles(&self) -> Vec<ProfileInfo> {
        self.property("Profiles")
            .map(parse_profiles)
            .unwrap_or_default()
    }

    /// `PerformanceDegraded` (`""`: not degraded).
    pub fn performance_degraded(&self) -> String {
        self.property("PerformanceDegraded")
            .and_then(|value| String::try_from(value).ok())
            .unwrap_or_default()
    }

    fn live(&self) -> Result<(PropertyCache, &'static Target), Error> {
        self.inner
            .current
            .borrow()
            .as_ref()
            .map(|live| (live.cache.clone(), live.target))
            .ok_or_else(|| Error::Gone("the power profiles daemon".to_owned()))
    }

    /// Sets `ActiveProfile`.
    pub async fn set_active(&self, profile: &Profile) -> Result<(), Error> {
        let (cache, _) = self.live()?;
        cache.set("ActiveProfile", profile.as_str()).await
    }

    /// `HoldProfile`.
    pub async fn hold(
        &self,
        profile: &Profile,
        reason: &str,
        application_id: &str,
    ) -> Result<ProfileHold, Error> {
        let (_, target) = self.live()?;
        let reply = self
            .inner
            .bus
            .call(
                target.name,
                target.path,
                target.name,
                "HoldProfile",
                &(profile.as_str(), reason, application_id),
            )
            .await?;
        let cookie: u32 = reply.body().deserialize()?;
        let owner = reply
            .header()
            .sender()
            .map_or_else(|| target.name.to_owned(), |sender| sender.to_string());
        Ok(ProfileHold {
            inner: HoldInner {
                cookie,
                bus: self.inner.bus.clone(),
                target,
                owner,
            },
        })
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&PowerProfilesChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl ProfilesInner {
    /// Watches both names; the first selection waits for both first answers
    /// so that the current name wins at startup.
    async fn start(weak: Weak<ProfilesInner>) {
        let Some(bus) = weak.upgrade().map(|inner| inner.bus.clone()) else {
            return;
        };
        let (current, legacy) = match (
            NameWatch::new(&bus, CURRENT.name),
            NameWatch::new(&bus, LEGACY.name),
        ) {
            (Ok(current), Ok(legacy)) => (current, legacy),
            (Err(error), _) | (_, Err(error)) => {
                log::warn!("watching the power profiles names failed: {error}");
                return;
            }
        };
        let known = async {
            while !(current.is_known() && legacy.is_known()) {
                sleep(Duration::from_millis(1)).await;
            }
        };
        let limit = async {
            sleep(LIMIT).await;
        };
        futures_lite::future::or(known, limit).await;
        let Some(inner) = weak.upgrade() else { return };
        let subscriptions: Vec<(NameWatch, Subscription)> = [current, legacy]
            .into_iter()
            .map(|watch| {
                let weak = weak.clone();
                let subscription = watch.subscribe(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        ProfilesInner::select(&inner);
                    }
                });
                (watch, subscription)
            })
            .collect();
        *inner.keep.borrow_mut() = subscriptions;
        ProfilesInner::select(&inner);
    }

    fn owned(inner: &ProfilesInner, target: &Target) -> bool {
        let keep = inner.keep.borrow();
        keep.iter()
            .any(|(watch, _)| watch.name() == target.name && watch.has_owner())
    }

    /// Follows whichever name has an owner, the current one first.
    fn select(inner: &Rc<ProfilesInner>) {
        // The daemon in use lost its owner.
        let lost = inner
            .current
            .borrow()
            .as_ref()
            .is_some_and(|live| !ProfilesInner::owned(inner, live.target));
        if lost {
            inner.generation.set(inner.generation.get() + 1);
            let live = inner.current.borrow_mut().take();
            drop(live);
            if inner.available.replace(false) {
                let callbacks = inner.callbacks.clone();
                callbacks.emit(&PowerProfilesChange::Available(false));
            }
        }
        let wanted = if ProfilesInner::owned(inner, &CURRENT) {
            Some(&CURRENT)
        } else if ProfilesInner::owned(inner, &LEGACY) {
            Some(&LEGACY)
        } else {
            None
        };
        let in_use = inner.current.borrow().as_ref().map(|live| live.target.name);
        if wanted.map(|target| target.name) == in_use {
            return;
        }
        inner.generation.set(inner.generation.get() + 1);
        let Some(target) = wanted else { return };
        let generation = inner.generation.get();
        let weak = Rc::downgrade(inner);
        let task = spawn_local(async move {
            if let Err(error) = ProfilesInner::switch(&weak, target, generation).await {
                log::debug!("following {} failed: {error}", target.name);
            }
        });
        let mut tasks = inner.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Loads `target` and makes it the daemon in use.
    async fn switch(
        weak: &Weak<ProfilesInner>,
        target: &'static Target,
        generation: u64,
    ) -> Result<(), Error> {
        let Some(bus) = weak.upgrade().map(|inner| inner.bus.clone()) else {
            return Ok(());
        };
        let cache = PropertyCache::new(&bus, target.name, target.path, target.name)?;
        if !wait_loaded(&cache, LIMIT).await {
            return Err(Error::Timeout);
        }
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        if inner.generation.get() != generation {
            return Ok(());
        }
        let forward = cache.subscribe({
            // Not the cache itself: that would be a cycle.
            let weak = weak.clone();
            move |_| {
                let Some(inner) = weak.upgrade() else { return };
                let loaded = inner
                    .current
                    .borrow()
                    .as_ref()
                    .is_some_and(|live| live.cache.is_loaded());
                if loaded && inner.available.get() {
                    let callbacks = inner.callbacks.clone();
                    drop(inner);
                    callbacks.emit(&PowerProfilesChange::Properties);
                }
            }
        });
        let previous = inner.current.borrow_mut().replace(Live {
            target,
            cache,
            _forward: forward,
        });
        drop(previous);
        // Switching between two daemons that are both up changes only the
        // values; otherwise the service just became available.
        let was_available = inner.available.replace(true);
        let callbacks = inner.callbacks.clone();
        drop(inner);
        if was_available {
            callbacks.emit(&PowerProfilesChange::Properties);
        } else {
            callbacks.emit(&PowerProfilesChange::Available(true));
        }
        Ok(())
    }
}
