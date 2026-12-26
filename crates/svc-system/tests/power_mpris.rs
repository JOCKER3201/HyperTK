//! HyperTK, no upstream counterpart: `hypertk_svc_system::mpris` against
//! fake media players on a private bus standing in for the session bus.
//!
//! Expected behaviour comes from the MPRIS D-Bus Interface Specification
//! 2.2 (`org.mpris.MediaPlayer2` and `org.mpris.MediaPlayer2.Player` at
//! `/org/mpris/MediaPlayer2`: `PlaybackStatus`, `Metadata` with
//! `mpris:trackid`, `mpris:length` in microseconds and `xesam:*`, `Rate`,
//! `Position`, the `Seeked` signal, `CanPlay`, `CanPause`, the methods) and
//! from Quickshell's documented derived values (`trackArtist` joined with
//! `", "`, `canTogglePlaying`, `togglePlaying`, the position estimate;
//! `docs/api/hypertk-svc-system.md` section 5).

mod power_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::Error;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{ObjectPath, Value};
use hypertk_svc_system::mpris::{MPRIS_NAMESPACE, MPRIS_PATH};
use hypertk_svc_system::{LoopStatus, Mpris, MprisChange, PlaybackState, PlayerChange};
use power_support::{CallLog, announce, record, run, until};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const TRACK: &str = "/org/example/track/7";

#[derive(Clone)]
struct PlayerState {
    status: String,
    rate: f64,
    shuffle: bool,
    loop_status: String,
    volume: f64,
    fullscreen: bool,
    title: String,
    artists: Vec<String>,
    album: String,
    art_url: String,
    length_us: Option<i64>,
    track_id: Option<String>,
    position_us: i64,
    can_play: bool,
    can_pause: bool,
    identity: String,
    desktop_entry: String,
}

impl PlayerState {
    fn new(identity: &str) -> PlayerState {
        PlayerState {
            status: "Playing".into(),
            rate: 1.0,
            shuffle: false,
            loop_status: "None".into(),
            volume: 0.5,
            fullscreen: false,
            title: "Song".into(),
            artists: vec!["A".into(), "B".into()],
            album: "Album".into(),
            art_url: "file:///art.png".into(),
            length_us: Some(180_000_000),
            track_id: Some(TRACK.into()),
            position_us: 10_000_000,
            can_play: false,
            can_pause: true,
            identity: identity.into(),
            desktop_entry: "firefox".into(),
        }
    }

    fn metadata(&self) -> HashMap<String, Value<'static>> {
        let mut map: HashMap<String, Value<'static>> = HashMap::new();
        map.insert("xesam:title".into(), Value::from(self.title.clone()));
        map.insert("xesam:artist".into(), Value::from(self.artists.clone()));
        map.insert("xesam:album".into(), Value::from(self.album.clone()));
        map.insert("mpris:artUrl".into(), Value::from(self.art_url.clone()));
        if let Some(length) = self.length_us {
            map.insert("mpris:length".into(), Value::from(length));
        }
        if let Some(track) = &self.track_id {
            map.insert(
                "mpris:trackid".into(),
                Value::from(ObjectPath::try_from(track.clone()).unwrap()),
            );
        }
        map
    }
}

type Shared = Arc<Mutex<PlayerState>>;

struct FakePlayer {
    state: Shared,
    log: CallLog,
}

impl FakePlayer {
    fn read<T>(&self, read: impl FnOnce(&PlayerState) -> T) -> T {
        read(&self.state.lock().unwrap())
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl FakePlayer {
    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.read(|s| s.status.clone())
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        self.read(|s| s.loop_status.clone())
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, value: String) {
        self.state.lock().unwrap().loop_status = value;
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.read(|s| s.rate)
    }

    #[zbus(property)]
    fn set_rate(&mut self, value: f64) {
        self.state.lock().unwrap().rate = value;
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.read(|s| s.shuffle)
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, value: bool) {
        self.state.lock().unwrap().shuffle = value;
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, Value<'static>> {
        self.read(|s| s.metadata())
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.read(|s| s.volume)
    }

    #[zbus(property)]
    fn set_volume(&mut self, value: f64) {
        self.state.lock().unwrap().volume = value;
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.read(|s| s.position_us)
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        0.25
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        4.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.read(|s| s.can_play)
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.read(|s| s.can_pause)
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(name = "Play")]
    fn play(&self) {
        self.log.push("Play");
    }

    #[zbus(name = "Pause")]
    fn pause(&self) {
        self.log.push("Pause");
    }

    #[zbus(name = "Stop")]
    fn stop(&self) {
        self.log.push("Stop");
    }

    #[zbus(name = "Next")]
    fn next(&self) {
        self.log.push("Next");
    }

    #[zbus(name = "Previous")]
    fn previous(&self) {
        self.log.push("Previous");
    }

    #[zbus(name = "Seek")]
    fn seek(&self, offset: i64) {
        self.log.push(format!("Seek({offset})"));
    }

    #[zbus(name = "SetPosition")]
    fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        self.log.push(format!("SetPosition({track},{position})"));
    }

    #[zbus(name = "OpenUri")]
    fn open_uri(&self, uri: String) {
        self.log.push(format!("OpenUri({uri})"));
    }
}

struct FakeRoot {
    state: Shared,
    log: CallLog,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl FakeRoot {
    #[zbus(property)]
    fn identity(&self) -> String {
        self.state.lock().unwrap().identity.clone()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        self.state.lock().unwrap().desktop_entry.clone()
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_set_fullscreen(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn fullscreen(&self) -> bool {
        self.state.lock().unwrap().fullscreen
    }

    #[zbus(property)]
    fn set_fullscreen(&mut self, value: bool) {
        self.state.lock().unwrap().fullscreen = value;
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["file".into(), "https".into()]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec!["audio/mpeg".into()]
    }

    #[zbus(name = "Raise")]
    fn raise(&self) {
        self.log.push("Raise");
    }

    #[zbus(name = "Quit")]
    fn quit(&self) {
        self.log.push("Quit");
    }
}

/// A fake player: its connection, state and call log. It serves its
/// objects but owns no name until the test asks.
struct Fake {
    connection: zbus::blocking::Connection,
    state: Shared,
    log: CallLog,
}

impl Fake {
    fn new(daemon: &PrivateBus, identity: &str) -> Fake {
        let state: Shared = Arc::new(Mutex::new(PlayerState::new(identity)));
        let log = CallLog::default();
        let connection = zbus::blocking::connection::Builder::address(daemon.address())
            .unwrap()
            .serve_at(
                MPRIS_PATH,
                FakeRoot {
                    state: state.clone(),
                    log: log.clone(),
                },
            )
            .unwrap()
            .serve_at(
                MPRIS_PATH,
                FakePlayer {
                    state: state.clone(),
                    log: log.clone(),
                },
            )
            .unwrap()
            .build()
            .unwrap();
        Fake {
            connection,
            state,
            log,
        }
    }

    fn name(&self, name: &str) {
        self.connection.request_name(name).unwrap();
    }

    fn announce(&self, changed: Vec<(&str, Value<'_>)>) {
        announce(&self.connection, MPRIS_PATH, PLAYER, changed);
    }

    fn seeked(&self, micros: i64) {
        self.connection
            .emit_signal(None::<&str>, MPRIS_PATH, PLAYER, "Seeked", &(micros,))
            .unwrap();
    }
}

#[test]
fn players_appear_in_order_and_show_their_properties() {
    let Some(daemon) = PrivateBus::start("mpapp") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let first = Fake::new(&daemon, "First Player");
    let second = Fake::new(&daemon, "Second Player");
    second.state.lock().unwrap().desktop_entry = "second.desktop".into();
    let elsewhere = daemon.blocking_connection().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        let (changes, callback) = record::<MprisChange>();
        let _subscription = mpris.subscribe(callback);
        assert!(mpris.players().is_empty());

        first.name("org.mpris.MediaPlayer2.first");
        until(|| mpris.players().len() == 1).await;
        // Outside the namespace: not a player.
        elsewhere
            .request_name("org.mpris.MediaPlayer2Elsewhere")
            .unwrap();
        second.name("org.mpris.MediaPlayer2.second.instance42");
        until(|| mpris.players().len() == 2).await;
        sleep(Duration::from_millis(100)).await;
        assert_eq!(mpris.players().len(), 2);

        let players = mpris.players();
        assert_eq!(players[0].bus_name(), "org.mpris.MediaPlayer2.first");
        assert_eq!(
            players[1].bus_name(),
            "org.mpris.MediaPlayer2.second.instance42"
        );
        assert!(players[0].bus_name().starts_with(MPRIS_NAMESPACE));
        let added: Vec<String> = changes
            .borrow()
            .iter()
            .map(|change| match change {
                MprisChange::Added(player) => player.bus_name(),
                MprisChange::Removed(_) => panic!("unexpected removal"),
            })
            .collect();
        assert_eq!(
            added,
            [
                "org.mpris.MediaPlayer2.first",
                "org.mpris.MediaPlayer2.second.instance42"
            ]
        );

        let player = &players[0];
        assert_eq!(player.identity(), "First Player");
        assert_eq!(player.desktop_entry(), "firefox");
        assert_eq!(players[1].desktop_entry(), "second");
        assert_eq!(player.root_capabilities(), (true, true, true, false));
        assert_eq!(player.supported_uri_schemes(), ["file", "https"]);
        assert_eq!(player.supported_mime_types(), ["audio/mpeg"]);
        assert_eq!(player.playback_state(), PlaybackState::Playing);
        assert!(player.is_playing());
        assert_eq!(player.loop_status(), Some(LoopStatus::None));
        assert_eq!(player.shuffle(), Some(false));
        assert_eq!(player.rates(), (1.0, 0.25, 4.0));
        assert_eq!(player.volume(), Some(0.5));
        // [CanControl, CanPlay, CanPause, CanSeek, CanGoNext, CanGoPrevious]
        assert_eq!(
            player.capabilities(),
            [true, false, true, true, true, false]
        );

        let metadata = player.metadata();
        assert_eq!(metadata.title, "Song");
        assert_eq!(metadata.artists, ["A", "B"]);
        assert_eq!(metadata.album, "Album");
        assert_eq!(metadata.art_url, "file:///art.png");
        assert_eq!(metadata.length, Some(Duration::from_secs(180)));
        assert_eq!(metadata.track_id.as_deref(), Some(TRACK));
        assert_eq!(metadata.url, None);
        assert_eq!(player.track_title(), "Song");
        assert_eq!(player.track_artist(), "A, B");
        assert_eq!(player.track_art_url(), "file:///art.png");
        assert_eq!(player.length(), Some(Duration::from_secs(180)));
        assert!(player.position_supported());
        assert_eq!(*player, mpris.players()[0]);
        assert_ne!(*player, players[1]);
    });
}

#[test]
fn toggling_follows_the_playback_state() {
    let Some(daemon) = PrivateBus::start("mptog") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    fake.name("org.mpris.MediaPlayer2.toggle");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        until(|| mpris.players().len() == 1).await;
        let player = mpris.players()[0].clone();
        let (changes, callback) = record::<PlayerChange>();
        let _subscription = player.subscribe(callback);

        // Playing: CanPause (true here) decides, and toggling pauses.
        assert!(player.can_toggle_playing());
        player.toggle_playing().await.unwrap();
        assert_eq!(fake.log.all(), ["Pause"]);

        // Paused: CanPlay (false here) decides, and toggling plays.
        fake.state.lock().unwrap().status = "Paused".into();
        fake.announce(vec![("PlaybackStatus", "Paused".into())]);
        until(|| player.playback_state() == PlaybackState::Paused).await;
        assert!(!player.is_playing());
        assert!(!player.can_toggle_playing());
        assert!(changes.borrow().iter().any(
            |change| matches!(change, PlayerChange::Properties(names) if names == &["PlaybackStatus"])
        ));
        player.toggle_playing().await.unwrap();
        assert_eq!(fake.log.all(), ["Pause", "Play"]);

        fake.state.lock().unwrap().can_play = true;
        fake.announce(vec![("CanPlay", true.into())]);
        until(|| player.can_toggle_playing()).await;

        fake.state.lock().unwrap().status = "Stopped".into();
        fake.announce(vec![("PlaybackStatus", "Stopped".into())]);
        until(|| player.playback_state() == PlaybackState::Stopped).await;
    });
}

#[test]
fn the_position_is_estimated_and_follows_seeks() {
    let Some(daemon) = PrivateBus::start("mppos") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    fake.name("org.mpris.MediaPlayer2.position");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        until(|| mpris.players().len() == 1).await;
        let player = mpris.players()[0].clone();
        let (changes, callback) = record::<PlayerChange>();
        let _subscription = player.subscribe(callback);

        // Get Position said 10 s while playing at rate 1.
        sleep(Duration::from_millis(300)).await;
        let position = player.position().as_secs_f64();
        assert!((position - 10.3).abs() < 0.15, "{position}");

        // Seeked.
        fake.state.lock().unwrap().position_us = 42_000_000;
        fake.seeked(42_000_000);
        until(|| {
            changes
                .borrow()
                .contains(&PlayerChange::Seeked(Duration::from_secs(42)))
        })
        .await;
        let position = player.position().as_secs_f64();
        assert!((42.0..42.15).contains(&position), "{position}");

        // Paused: the position stays where the player says.
        fake.state.lock().unwrap().position_us = 43_000_000;
        fake.state.lock().unwrap().status = "Paused".into();
        fake.announce(vec![("PlaybackStatus", "Paused".into())]);
        until(|| !player.is_playing()).await;
        until(|| {
            changes
                .borrow()
                .contains(&PlayerChange::Seeked(Duration::from_secs(43)))
        })
        .await;
        let paused = player.position();
        assert_eq!(paused, Duration::from_secs(43));
        sleep(Duration::from_millis(250)).await;
        assert_eq!(player.position(), paused);

        // The rate scales the estimate.
        {
            let mut state = fake.state.lock().unwrap();
            state.position_us = 50_000_000;
            state.rate = 2.0;
            state.status = "Playing".into();
        }
        fake.announce(vec![
            ("Rate", 2.0f64.into()),
            ("PlaybackStatus", "Playing".into()),
        ]);
        until(|| player.is_playing() && player.rates().0 == 2.0).await;
        until(|| {
            changes
                .borrow()
                .contains(&PlayerChange::Seeked(Duration::from_secs(50)))
        })
        .await;
        sleep(Duration::from_millis(300)).await;
        let position = player.position().as_secs_f64();
        assert!((position - 50.6).abs() < 0.2, "{position}");

        // Never past the length.
        fake.state.lock().unwrap().position_us = 179_900_000;
        fake.seeked(179_900_000);
        sleep(Duration::from_millis(600)).await;
        assert_eq!(player.position(), Duration::from_secs(180));
    });
}

#[test]
fn a_new_track_starts_over() {
    let Some(daemon) = PrivateBus::start("mptrk") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    fake.name("org.mpris.MediaPlayer2.tracks");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        until(|| mpris.players().len() == 1).await;
        let player = mpris.players()[0].clone();
        {
            let mut state = fake.state.lock().unwrap();
            state.title = "Next song".into();
            state.artists = vec!["C".into()];
            state.length_us = Some(60_000_000);
            state.track_id = Some("/org/example/track/8".into());
            state.position_us = 2_000_000;
        }
        let metadata = Value::from(fake.state.lock().unwrap().metadata());
        fake.announce(vec![("Metadata", metadata)]);
        until(|| player.track_title() == "Next song").await;
        assert_eq!(player.track_artist(), "C");
        assert_eq!(player.length(), Some(Duration::from_secs(60)));
        // The player said 2 s; whatever it said last is the base.
        sleep(Duration::from_millis(200)).await;
        let position = player.position().as_secs_f64();
        assert!((2.0..2.6).contains(&position), "{position}");
    });
}

#[test]
fn a_player_that_loses_its_name_is_removed_and_a_restart_is_a_new_player() {
    let Some(daemon) = PrivateBus::start("mpgone") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    fake.name("org.mpris.MediaPlayer2.restart");
    let restarted = Fake::new(&daemon, "Player again");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        let (changes, callback) = record::<MprisChange>();
        let _subscription = mpris.subscribe(callback);
        until(|| mpris.players().len() == 1).await;
        let old = mpris.players()[0].clone();

        fake.connection
            .release_name("org.mpris.MediaPlayer2.restart")
            .unwrap();
        until(|| mpris.players().is_empty()).await;
        assert!(
            changes
                .borrow()
                .contains(&MprisChange::Removed(old.clone()))
        );

        restarted.name("org.mpris.MediaPlayer2.restart");
        until(|| mpris.players().len() == 1).await;
        let new = mpris.players()[0].clone();
        assert_ne!(new, old);
        assert_eq!(new.identity(), "Player again");
        assert_eq!(old.identity(), "Player");

        // The name moving to another connection in one step (replacement)
        // is a removal and an addition too.
        drop(fake);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(mpris.players().len(), 1);
        drop(restarted);
        until(|| mpris.players().is_empty()).await;
        let removed = changes
            .borrow()
            .iter()
            .filter(|change| matches!(change, MprisChange::Removed(_)))
            .count();
        assert_eq!(removed, 2);
    });
}

#[test]
fn control_methods_and_setters_reach_the_player() {
    let Some(daemon) = PrivateBus::start("mpctl") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    fake.name("org.mpris.MediaPlayer2.control");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        until(|| mpris.players().len() == 1).await;
        let player = mpris.players()[0].clone();
        player.play().await.unwrap();
        player.pause().await.unwrap();
        player.stop().await.unwrap();
        player.next().await.unwrap();
        player.previous().await.unwrap();
        player.seek(-5_000_000).await.unwrap();
        player.set_position(Duration::from_secs(30)).await.unwrap();
        player.open_uri("file:///song.mp3").await.unwrap();
        player.raise().await.unwrap();
        player.quit().await.unwrap();
        assert_eq!(
            fake.log.all(),
            [
                "Play",
                "Pause",
                "Stop",
                "Next",
                "Previous",
                "Seek(-5000000)",
                format!("SetPosition({TRACK},30000000)").as_str(),
                "OpenUri(file:///song.mp3)",
                "Raise",
                "Quit",
            ]
        );

        player.set_loop_status(LoopStatus::Playlist).await.unwrap();
        player.set_shuffle(true).await.unwrap();
        player.set_volume(0.8).await.unwrap();
        player.set_rate(1.5).await.unwrap();
        player.set_fullscreen(true).await.unwrap();
        until(|| {
            player.loop_status() == Some(LoopStatus::Playlist)
                && player.shuffle() == Some(true)
                && player.volume() == Some(0.8)
                && player.rates().0 == 1.5
                && player.root_capabilities().3
        })
        .await;
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(state.loop_status, "Playlist");
            assert!(state.shuffle && state.fullscreen);
            assert_eq!((state.volume, state.rate), (0.8, 1.5));
        }

        // Without a track id there is nothing to set the position of.
        fake.state.lock().unwrap().track_id = None;
        let metadata = Value::from(fake.state.lock().unwrap().metadata());
        fake.announce(vec![("Metadata", metadata)]);
        until(|| player.metadata().track_id.is_none()).await;
        let error = player
            .set_position(Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Gone(_)), "{error:?}");
    });
}

#[test]
fn a_hostile_rate_does_not_break_the_position() {
    // Any client of the session bus can be a player and publish any `d`
    // as its Rate; a huge or infinite rate made the estimate too large for
    // a Duration (std::time::Duration::from_secs_f64 panics on it).
    let Some(daemon) = PrivateBus::start("mprate") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = Fake::new(&daemon, "Player");
    {
        let mut state = fake.state.lock().unwrap();
        state.rate = f64::INFINITY;
        state.length_us = None;
    }
    fake.name("org.mpris.MediaPlayer2.hostile");
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let mpris = Mpris::new(&bus).unwrap();
        until(|| mpris.players().len() == 1).await;
        let player = mpris.players()[0].clone();
        until(|| player.position_supported()).await;
        sleep(Duration::from_millis(20)).await;
        let _ = player.position();
        // A rate of 1e300 overflows any Duration too, and NaN is no rate.
        for rate in [1e300, f64::NAN, f64::NEG_INFINITY] {
            fake.state.lock().unwrap().rate = rate;
            fake.announce(vec![("Rate", rate.into())]);
            until(|| {
                let seen = player.rates().0;
                seen == rate || (rate.is_nan() && seen.is_nan())
            })
            .await;
            sleep(Duration::from_millis(20)).await;
            let _ = player.position();
        }
        // A sane rate works as before.
        fake.state.lock().unwrap().rate = 1.0;
        fake.announce(vec![("Rate", 1.0f64.into())]);
        until(|| player.rates().0 == 1.0).await;
        assert!(player.position() < Duration::from_secs(3600));
    });
}
