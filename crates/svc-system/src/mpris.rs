//! HyperTK, no upstream counterpart: media players over D-Bus, written from
//! the MPRIS D-Bus Interface Specification 2.2 (`org.mpris.MediaPlayer2`
//! and `org.mpris.MediaPlayer2.Player` at `/org/mpris/MediaPlayer2`, the
//! `xesam:`/`mpris:` metadata keys). Owner: svc-system-power.
//!
//! - Players are found by a [`NamespaceWatch`]
//!   on `org.mpris.MediaPlayer2` (names `org.mpris.MediaPlayer2.<player>`,
//!   possibly with an instance suffix); a player appears once both
//!   interfaces' properties loaded ([`MprisChange::Added`]) and goes when
//!   its name loses its owner ([`MprisChange::Removed`]).
//! - Properties come from two property caches; changes are tracked per
//!   property ([`PlayerChange::Properties`]).
//! - **Position.** Players do not announce `Position` changes. The service
//!   keeps a base (position, time, rate): set from `Get Position` when the
//!   player loads, at every `Seeked(x)` signal, and at every change of
//!   `PlaybackStatus`, `Rate` or `Metadata` (then `Get Position` again).
//!   [`Player::position`] is `base + elapsed · rate` while playing, the base
//!   otherwise, clamped to `0..=length` when the length is known.
//!   [`PlayerChange::Seeked`] reports a jump. This is what Quickshell's
//!   `MprisPlayer.position` does as its documentation describes it.
//! - **Order and retries.** [`Mpris::players`] keeps the order in which the
//!   names appeared, whichever player finished loading first. A name whose
//!   objects are not served yet is asked again (five attempts, 250 ms
//!   apart). Calls and property caches use the name's unique owner, so a
//!   restarted player is a new [`Player`]. `DesktopEntry` is returned without
//!   a `.desktop` suffix when the player sent one. A new `mpris:trackid`
//!   starts the position estimate at zero until the player answers.
//!   [`PlayerChange::Seeked`] follows every `Seeked` signal and every new
//!   base after a change of `PlaybackStatus`, `Rate` or `Metadata` (after
//!   the player's `Get Position` answer; the estimate is rebased at once, so
//!   a pause freezes the position where it was).
//! - Quickshell's derived values: `isPlaying` (`PlaybackStatus` is
//!   `Playing`), `canTogglePlaying` (`CanPause` while playing, `CanPlay`
//!   otherwise), `togglePlaying()` (`Pause` while playing, `Play`
//!   otherwise), `trackArtist` (`xesam:artist` joined with `", "`),
//!   `lengthSupported`/`positionSupported` (the metadata has
//!   `mpris:length`; the player answered `Get Position`), `volumeSupported`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::{Subscription, Task, sleep, spawn_local};
use hypertk_dbus::zvariant::{ObjectPath, OwnedValue, Value};
use hypertk_dbus::{
    Bus, Error, NameOwnerChange, NamespaceWatch, PropertiesChange, PropertyCache, SignalWatch,
    signal_rule,
};

use crate::logind::shared::{Callbacks, wait_loaded};

const ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long a player's properties may take to load.
const LOAD_LIMIT: Duration = Duration::from_secs(5);
/// A player that registers its name before it serves its objects is asked
/// again this many times.
const LOAD_ATTEMPTS: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(250);

/// The namespace of player names.
pub const MPRIS_NAMESPACE: &str = "org.mpris.MediaPlayer2";
/// The object path every player serves.
pub const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";

/// `PlaybackStatus`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PlaybackState {
    /// `Playing`.
    Playing,
    /// `Paused`.
    Paused,
    /// `Stopped` (also anything unknown).
    #[default]
    Stopped,
}

/// `LoopStatus`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum LoopStatus {
    /// `None`.
    #[default]
    None,
    /// `Track`.
    Track,
    /// `Playlist`.
    Playlist,
}

/// The metadata the shell shows.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TrackMetadata {
    /// `mpris:trackid`.
    pub track_id: Option<String>,
    /// `xesam:title`.
    pub title: String,
    /// `xesam:artist`.
    pub artists: Vec<String>,
    /// `xesam:album`.
    pub album: String,
    /// `xesam:albumArtist`.
    pub album_artists: Vec<String>,
    /// `mpris:artUrl`.
    pub art_url: String,
    /// `mpris:length`.
    pub length: Option<Duration>,
    /// `xesam:url`.
    pub url: Option<String>,
}

/// What changed on a [`Player`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PlayerChange {
    /// These properties changed (D-Bus names of either interface).
    Properties(Vec<String>),
    /// The position jumped (`Seeked`, or a new base after a state change).
    Seeked(Duration),
}

/// One media player. A handle: clones are the same player. `!Send`.
#[derive(Clone)]
pub struct Player {
    inner: Rc<PlayerInner>,
}

struct PlayerInner {
    bus: Bus,
    bus_name: String,
    /// The unique name the well-known name had when the player loaded;
    /// calls and watches use it.
    owner: String,
    root: PropertyCache,
    player: PropertyCache,
    base: Cell<Base>,
    position_supported: Cell<bool>,
    /// Bumped by every `Seeked` and every new base; an older `Get Position`
    /// answer is dropped.
    position_epoch: Cell<u64>,
    track_id: RefCell<Option<String>>,
    callbacks: Rc<Callbacks<PlayerChange>>,
    tasks: RefCell<Vec<Task<()>>>,
    keep: RefCell<PlayerKeep>,
}

#[derive(Default)]
struct PlayerKeep {
    _seeked: Option<SignalWatch>,
    _subscriptions: Vec<Subscription>,
}

/// What the position estimate starts from.
#[derive(Clone, Copy)]
struct Base {
    seconds: f64,
    at: Instant,
    rate: f64,
    playing: bool,
}

impl Base {
    /// The unclamped position now.
    fn estimate(&self) -> f64 {
        // The rate comes from the player: one that is no number does not
        // scale anything.
        let rate = if self.rate.is_finite() {
            self.rate
        } else {
            1.0
        };
        if self.playing {
            self.seconds + self.at.elapsed().as_secs_f64() * rate
        } else {
            self.seconds
        }
    }
}

/// Seconds as a `Duration`: negative and NaN are 0, too large is
/// `Duration::MAX` (the values come from players on the bus;
/// `Duration::from_secs_f64` panics on them).
fn duration_from_seconds(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX)
}

impl PartialEq for Player {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Player")
            .field("bus_name", &self.inner.bus_name)
            .field("identity", &self.identity())
            .finish_non_exhaustive()
    }
}

fn value_string(value: &Value<'_>) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.to_string()),
        Value::ObjectPath(path) => Some(path.to_string()),
        Value::Value(inner) => value_string(inner),
        _ => None,
    }
}

/// `as`, or a single `s` (some players send the artist as a plain string).
fn value_strings(value: &Value<'_>) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().filter_map(value_string).collect(),
        Value::Value(inner) => value_strings(inner),
        other => value_string(other).into_iter().collect(),
    }
}

/// Integers of any width (players differ on `mpris:length`).
fn value_micros(value: &Value<'_>) -> Option<i64> {
    match value {
        Value::I64(number) => Some(*number),
        Value::U64(number) => i64::try_from(*number).ok(),
        Value::I32(number) => Some(i64::from(*number)),
        Value::U32(number) => Some(i64::from(*number)),
        Value::I16(number) => Some(i64::from(*number)),
        Value::U16(number) => Some(i64::from(*number)),
        Value::F64(number) => Some(*number as i64),
        Value::Value(inner) => value_micros(inner),
        _ => None,
    }
}

fn parse_metadata(map: &HashMap<String, OwnedValue>) -> TrackMetadata {
    let text = |key: &str| {
        map.get(key)
            .and_then(|value| value_string(value))
            .unwrap_or_default()
    };
    let texts = |key: &str| {
        map.get(key)
            .map(|value| value_strings(value))
            .unwrap_or_default()
    };
    TrackMetadata {
        track_id: map
            .get("mpris:trackid")
            .and_then(|value| value_string(value)),
        title: text("xesam:title"),
        artists: texts("xesam:artist"),
        album: text("xesam:album"),
        album_artists: texts("xesam:albumArtist"),
        art_url: text("mpris:artUrl"),
        length: map
            .get("mpris:length")
            .and_then(|value| value_micros(value))
            .and_then(|micros| u64::try_from(micros).ok())
            .map(Duration::from_micros),
        url: map.get("xesam:url").and_then(|value| value_string(value)),
    }
}

impl Player {
    fn text(&self, cache: &PropertyCache, name: &str) -> String {
        cache.get_as::<String>(name).unwrap_or_default()
    }

    fn flag(&self, cache: &PropertyCache, name: &str) -> bool {
        cache.get_as::<bool>(name).unwrap_or(false)
    }

    /// The bus name (`org.mpris.MediaPlayer2.<player>`).
    pub fn bus_name(&self) -> String {
        self.inner.bus_name.clone()
    }

    /// `Identity`.
    pub fn identity(&self) -> String {
        self.text(&self.inner.root, "Identity")
    }

    /// `DesktopEntry` (without `.desktop`).
    pub fn desktop_entry(&self) -> String {
        let entry = self.text(&self.inner.root, "DesktopEntry");
        match entry.strip_suffix(".desktop") {
            Some(stem) => stem.to_owned(),
            None => entry,
        }
    }

    /// `CanQuit`, `CanRaise`, `CanSetFullscreen` and `Fullscreen`.
    pub fn root_capabilities(&self) -> (bool, bool, bool, bool) {
        let root = &self.inner.root;
        (
            self.flag(root, "CanQuit"),
            self.flag(root, "CanRaise"),
            self.flag(root, "CanSetFullscreen"),
            self.flag(root, "Fullscreen"),
        )
    }

    /// `SupportedUriSchemes`.
    pub fn supported_uri_schemes(&self) -> Vec<String> {
        self.inner
            .root
            .get_as::<Vec<String>>("SupportedUriSchemes")
            .unwrap_or_default()
    }

    /// `SupportedMimeTypes`.
    pub fn supported_mime_types(&self) -> Vec<String> {
        self.inner
            .root
            .get_as::<Vec<String>>("SupportedMimeTypes")
            .unwrap_or_default()
    }

    /// `PlaybackStatus`.
    pub fn playback_state(&self) -> PlaybackState {
        match self.text(&self.inner.player, "PlaybackStatus").as_str() {
            "Playing" => PlaybackState::Playing,
            "Paused" => PlaybackState::Paused,
            _ => PlaybackState::Stopped,
        }
    }

    /// `PlaybackStatus` is `Playing`.
    pub fn is_playing(&self) -> bool {
        self.playback_state() == PlaybackState::Playing
    }

    /// `LoopStatus`, when the player has it.
    pub fn loop_status(&self) -> Option<LoopStatus> {
        let text = self.inner.player.get_as::<String>("LoopStatus")?;
        Some(match text.as_str() {
            "Track" => LoopStatus::Track,
            "Playlist" => LoopStatus::Playlist,
            _ => LoopStatus::None,
        })
    }

    /// `Shuffle`, when the player has it.
    pub fn shuffle(&self) -> Option<bool> {
        self.inner.player.get_as::<bool>("Shuffle")
    }

    /// `Rate`, `MinimumRate`, `MaximumRate` (1 when absent).
    pub fn rates(&self) -> (f64, f64, f64) {
        let rate = |name: &str| self.inner.player.get_as::<f64>(name).unwrap_or(1.0);
        (rate("Rate"), rate("MinimumRate"), rate("MaximumRate"))
    }

    /// `Volume`, when the player has it.
    pub fn volume(&self) -> Option<f64> {
        self.inner.player.get_as::<f64>("Volume")
    }

    /// `Metadata`.
    pub fn metadata(&self) -> TrackMetadata {
        self.inner
            .player
            .get_as::<HashMap<String, OwnedValue>>("Metadata")
            .map(|map| parse_metadata(&map))
            .unwrap_or_default()
    }

    /// `xesam:title`.
    pub fn track_title(&self) -> String {
        self.metadata().title
    }

    /// `xesam:artist` joined with `", "`.
    pub fn track_artist(&self) -> String {
        self.metadata().artists.join(", ")
    }

    /// `mpris:artUrl`.
    pub fn track_art_url(&self) -> String {
        self.metadata().art_url
    }

    /// `mpris:length`, when known.
    pub fn length(&self) -> Option<Duration> {
        self.metadata().length
    }

    /// The estimated position (module docs).
    pub fn position(&self) -> Duration {
        let mut seconds = self.inner.base.get().estimate();
        if let Some(length) = self.length() {
            seconds = seconds.min(length.as_secs_f64());
        }
        duration_from_seconds(seconds)
    }

    /// Whether the player answered `Get Position`.
    pub fn position_supported(&self) -> bool {
        self.inner.position_supported.get()
    }

    /// `CanControl`, `CanPlay`, `CanPause`, `CanSeek`, `CanGoNext`,
    /// `CanGoPrevious`, in this order.
    pub fn capabilities(&self) -> [bool; 6] {
        let player = &self.inner.player;
        [
            self.flag(player, "CanControl"),
            self.flag(player, "CanPlay"),
            self.flag(player, "CanPause"),
            self.flag(player, "CanSeek"),
            self.flag(player, "CanGoNext"),
            self.flag(player, "CanGoPrevious"),
        ]
    }

    /// `CanPause` while playing, `CanPlay` otherwise.
    pub fn can_toggle_playing(&self) -> bool {
        let name = if self.is_playing() {
            "CanPause"
        } else {
            "CanPlay"
        };
        self.flag(&self.inner.player, name)
    }

    async fn call<B>(&self, interface: &str, method: &str, body: &B) -> Result<(), Error>
    where
        B: serde::Serialize + hypertk_dbus::zvariant::DynamicType,
    {
        self.inner
            .bus
            .call(&self.inner.owner, MPRIS_PATH, interface, method, body)
            .await?;
        Ok(())
    }

    /// `Play`.
    pub async fn play(&self) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Play", &()).await
    }

    /// `Pause`.
    pub async fn pause(&self) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Pause", &()).await
    }

    /// `Pause` while playing, `Play` otherwise.
    pub async fn toggle_playing(&self) -> Result<(), Error> {
        if self.is_playing() {
            self.pause().await
        } else {
            self.play().await
        }
    }

    /// `Stop`.
    pub async fn stop(&self) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Stop", &()).await
    }

    /// `Next`.
    pub async fn next(&self) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Next", &()).await
    }

    /// `Previous`.
    pub async fn previous(&self) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Previous", &()).await
    }

    /// `Seek(offset)` in microseconds (negative: back).
    pub async fn seek(&self, offset_us: i64) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "Seek", &(offset_us,)).await
    }

    /// `SetPosition(track_id, position)`; [`Error::Gone`] without a track
    /// id.
    pub async fn set_position(&self, position: Duration) -> Result<(), Error> {
        let Some(track_id) = self.metadata().track_id else {
            return Err(Error::Gone("the player's current track".to_owned()));
        };
        let track = ObjectPath::try_from(track_id.as_str())?;
        let micros = i64::try_from(position.as_micros()).unwrap_or(i64::MAX);
        self.call(PLAYER_INTERFACE, "SetPosition", &(track, micros))
            .await
    }

    /// `OpenUri`.
    pub async fn open_uri(&self, uri: &str) -> Result<(), Error> {
        self.call(PLAYER_INTERFACE, "OpenUri", &(uri,)).await
    }

    /// `Raise`.
    pub async fn raise(&self) -> Result<(), Error> {
        self.call(ROOT_INTERFACE, "Raise", &()).await
    }

    /// `Quit`.
    pub async fn quit(&self) -> Result<(), Error> {
        self.call(ROOT_INTERFACE, "Quit", &()).await
    }

    /// Sets `LoopStatus`.
    pub async fn set_loop_status(&self, status: LoopStatus) -> Result<(), Error> {
        let word = match status {
            LoopStatus::None => "None",
            LoopStatus::Track => "Track",
            LoopStatus::Playlist => "Playlist",
        };
        self.inner.player.set("LoopStatus", word).await
    }

    /// Sets `Shuffle`.
    pub async fn set_shuffle(&self, shuffle: bool) -> Result<(), Error> {
        self.inner.player.set("Shuffle", shuffle).await
    }

    /// Sets `Volume`.
    pub async fn set_volume(&self, volume: f64) -> Result<(), Error> {
        self.inner.player.set("Volume", volume).await
    }

    /// Sets `Rate`.
    pub async fn set_rate(&self, rate: f64) -> Result<(), Error> {
        self.inner.player.set("Rate", rate).await
    }

    /// Sets `Fullscreen`.
    pub async fn set_fullscreen(&self, fullscreen: bool) -> Result<(), Error> {
        self.inner.root.set("Fullscreen", fullscreen).await
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&PlayerChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl PlayerInner {
    /// Loads the player behind `bus_name` (owned by `owner`): both
    /// interfaces' properties and the first position. The `Seeked` rule is
    /// added before the first question.
    async fn load(bus: &Bus, bus_name: &str, owner: &str) -> Result<Player, Error> {
        let hook: Rc<OnceCell<Weak<PlayerInner>>> = Rc::new(OnceCell::new());
        let rule = signal_rule(
            Some(owner),
            Some(MPRIS_PATH),
            PLAYER_INTERFACE,
            Some("Seeked"),
        )?;
        let seeked = {
            let hook = hook.clone();
            SignalWatch::new(bus, rule, move |message| {
                let Some(inner) = hook.get().and_then(Weak::upgrade) else {
                    return;
                };
                if let Ok((micros,)) = message.body().deserialize::<(i64,)>() {
                    PlayerInner::seeked(&inner, micros);
                }
            })
            .await?
        };
        let root = PropertyCache::new(bus, owner, MPRIS_PATH, ROOT_INTERFACE)?;
        let player = PropertyCache::new(bus, owner, MPRIS_PATH, PLAYER_INTERFACE)?;
        root.refresh().await?;
        player.refresh().await?;
        if !wait_loaded(&root, LOAD_LIMIT).await || !wait_loaded(&player, LOAD_LIMIT).await {
            return Err(Error::Timeout);
        }
        let position = PlayerInner::get_position(bus, owner).await;
        let playing = player.get_as::<String>("PlaybackStatus").as_deref() == Some("Playing");
        let rate = player.get_as::<f64>("Rate").unwrap_or(1.0);
        let metadata = player
            .get_as::<HashMap<String, OwnedValue>>("Metadata")
            .map(|map| parse_metadata(&map))
            .unwrap_or_default();
        let inner = Rc::new(PlayerInner {
            bus: bus.clone(),
            bus_name: bus_name.to_owned(),
            owner: owner.to_owned(),
            root,
            player,
            base: Cell::new(Base {
                seconds: position.unwrap_or(0.0),
                at: Instant::now(),
                rate,
                playing,
            }),
            position_supported: Cell::new(position.is_some()),
            position_epoch: Cell::new(0),
            track_id: RefCell::new(metadata.track_id),
            callbacks: Callbacks::new(),
            tasks: RefCell::new(Vec::new()),
            keep: RefCell::new(PlayerKeep::default()),
        });
        let _ = hook.set(Rc::downgrade(&inner));
        let weak = Rc::downgrade(&inner);
        let subscriptions = [&inner.root, &inner.player]
            .into_iter()
            .map(|cache| {
                let weak = weak.clone();
                cache.subscribe(move |change| {
                    if let Some(inner) = weak.upgrade() {
                        PlayerInner::properties_changed(&inner, change);
                    }
                })
            })
            .collect();
        *inner.keep.borrow_mut() = PlayerKeep {
            _seeked: Some(seeked),
            _subscriptions: subscriptions,
        };
        Ok(Player { inner })
    }

    /// `Get Position` in seconds; `None` when the player does not answer.
    async fn get_position(bus: &Bus, owner: &str) -> Option<f64> {
        let reply = bus
            .call(
                owner,
                MPRIS_PATH,
                PROPERTIES,
                "Get",
                &(PLAYER_INTERFACE, "Position"),
            )
            .await
            .ok()?;
        let value: OwnedValue = reply.body().deserialize().ok()?;
        let micros = value_micros(&value)?;
        Some(micros as f64 / 1_000_000.0)
    }

    fn spawn(inner: &Rc<PlayerInner>, future: impl Future<Output = ()> + 'static) {
        let task = spawn_local(future);
        let mut tasks = inner.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// The `Seeked` signal: the position is where the player says.
    fn seeked(inner: &Rc<PlayerInner>, micros: i64) {
        inner.position_epoch.set(inner.position_epoch.get() + 1);
        let seconds = micros as f64 / 1_000_000.0;
        let mut base = inner.base.get();
        base.seconds = seconds;
        base.at = Instant::now();
        inner.base.set(base);
        let callbacks = inner.callbacks.clone();
        callbacks.emit(&PlayerChange::Seeked(duration_from_seconds(seconds)));
    }

    /// Properties of either interface changed. A change of the playback
    /// state, the rate or the metadata starts a new base: first from the
    /// estimate (so that the position stays put when pausing), then from
    /// the player's own answer.
    fn properties_changed(inner: &Rc<PlayerInner>, change: &PropertiesChange) {
        let affects_position = change
            .changed
            .iter()
            .any(|name| matches!(name.as_str(), "PlaybackStatus" | "Rate" | "Metadata"));
        if affects_position {
            let old = inner.base.get();
            let player = Player {
                inner: inner.clone(),
            };
            let mut seconds = old.estimate();
            let metadata = player.metadata();
            let new_track = {
                let mut track_id = inner.track_id.borrow_mut();
                let changed = *track_id != metadata.track_id;
                *track_id = metadata.track_id.clone();
                changed
            };
            if new_track {
                // A new track starts at its beginning until the player says
                // otherwise.
                seconds = 0.0;
            }
            inner.position_epoch.set(inner.position_epoch.get() + 1);
            inner.base.set(Base {
                seconds,
                at: Instant::now(),
                rate: inner.player.get_as::<f64>("Rate").unwrap_or(1.0),
                playing: player.is_playing(),
            });
        }
        let callbacks = inner.callbacks.clone();
        callbacks.emit(&PlayerChange::Properties(change.changed.clone()));
        if affects_position {
            let weak = Rc::downgrade(inner);
            let epoch = inner.position_epoch.get();
            let (bus, owner) = (inner.bus.clone(), inner.owner.clone());
            PlayerInner::spawn(inner, async move {
                let Some(seconds) = PlayerInner::get_position(&bus, &owner).await else {
                    return;
                };
                let Some(inner) = weak.upgrade() else { return };
                if inner.position_epoch.get() != epoch {
                    return;
                }
                let mut base = inner.base.get();
                base.seconds = seconds;
                base.at = Instant::now();
                inner.base.set(base);
                inner.position_supported.set(true);
                let callbacks = inner.callbacks.clone();
                drop(inner);
                callbacks.emit(&PlayerChange::Seeked(duration_from_seconds(seconds)));
            });
        }
    }
}

/// What changed in [`Mpris`].
#[derive(Clone, Debug, PartialEq)]
pub enum MprisChange {
    /// A player appeared (loaded).
    Added(Player),
    /// A player went away.
    Removed(Player),
}

/// The media players of a bus. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Mpris {
    inner: Rc<MprisInner>,
}

struct MprisInner {
    bus: Bus,
    slots: RefCell<Vec<Slot>>,
    callbacks: Rc<Callbacks<MprisChange>>,
    keep: RefCell<Option<(NamespaceWatch, Subscription)>>,
}

/// A name in the namespace, in order of appearance; the player is there
/// once it loaded.
struct Slot {
    bus_name: String,
    owner: String,
    player: Option<Player>,
    _task: Task<()>,
}

impl fmt::Debug for Mpris {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mpris")
            .field("players", &self.players())
            .finish_non_exhaustive()
    }
}

impl Mpris {
    /// Follows the players on `session`.
    pub fn new(session: &Bus) -> Result<Mpris, Error> {
        let watch = NamespaceWatch::new(session, MPRIS_NAMESPACE)?;
        let inner = Rc::new(MprisInner {
            bus: session.clone(),
            slots: RefCell::new(Vec::new()),
            callbacks: Callbacks::new(),
            keep: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let subscription = watch.subscribe(move |change| {
            if let Some(inner) = weak.upgrade() {
                MprisInner::name_changed(&inner, change);
            }
        });
        *inner.keep.borrow_mut() = Some((watch, subscription));
        Ok(Mpris { inner })
    }

    /// The loaded players, in the order they appeared (QML's
    /// `Mpris.players`).
    pub fn players(&self) -> Vec<Player> {
        self.inner
            .slots
            .borrow()
            .iter()
            .filter_map(|slot| slot.player.clone())
            .collect()
    }

    /// Calls `callback` for each player added or removed.
    pub fn subscribe(&self, callback: impl FnMut(&MprisChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl MprisInner {
    fn name_changed(inner: &Rc<MprisInner>, change: &NameOwnerChange) {
        // The namespace covers its own name too; players are below it.
        if !change
            .name
            .strip_prefix(MPRIS_NAMESPACE)
            .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1)
        {
            return;
        }
        if change.old_owner.is_some() {
            MprisInner::remove(inner, &change.name);
        }
        if let Some(owner) = &change.new_owner {
            MprisInner::add(inner, &change.name, owner);
        }
    }

    fn remove(inner: &Rc<MprisInner>, bus_name: &str) {
        let removed = {
            let mut slots = inner.slots.borrow_mut();
            slots
                .iter()
                .position(|slot| slot.bus_name == bus_name)
                .map(|index| slots.remove(index))
        };
        let Some(slot) = removed else { return };
        let player = slot.player.clone();
        // Cancels a load that is still running.
        drop(slot);
        if let Some(player) = player {
            let callbacks = inner.callbacks.clone();
            callbacks.emit(&MprisChange::Removed(player));
        }
    }

    fn add(inner: &Rc<MprisInner>, bus_name: &str, owner: &str) {
        let weak = Rc::downgrade(inner);
        let (bus, name, owner_name) = (inner.bus.clone(), bus_name.to_owned(), owner.to_owned());
        let task = spawn_local(async move {
            let mut last = None;
            for attempt in 0..LOAD_ATTEMPTS {
                if attempt > 0 {
                    sleep(RETRY_DELAY).await;
                }
                match PlayerInner::load(&bus, &name, &owner_name).await {
                    Ok(player) => {
                        MprisInner::loaded(&weak, &name, &owner_name, player);
                        return;
                    }
                    Err(error) => last = Some(error),
                }
            }
            if let Some(error) = last {
                log::debug!("{name} is not a usable media player: {error}");
            }
        });
        inner.slots.borrow_mut().push(Slot {
            bus_name: bus_name.to_owned(),
            owner: owner.to_owned(),
            player: None,
            _task: task,
        });
    }

    fn loaded(weak: &Weak<MprisInner>, bus_name: &str, owner: &str, player: Player) {
        let Some(inner) = weak.upgrade() else { return };
        {
            let mut slots = inner.slots.borrow_mut();
            let Some(slot) = slots
                .iter_mut()
                .find(|slot| slot.bus_name == bus_name && slot.owner == owner)
            else {
                return;
            };
            slot.player = Some(player.clone());
        }
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&MprisChange::Added(player));
    }
}
