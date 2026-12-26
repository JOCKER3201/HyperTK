//! HyperTK, no upstream counterpart: a private `dbus-daemon` for tests
//! (feature `testing`).
//!
//! The daemon runs with a configuration written here: a `session` bus that
//! listens on a socket in a [`ShortTempDir`], EXTERNAL authentication, every
//! name ownable, and no service directories, so nothing is ever activated.
//! It is started with a cleared environment (`PATH` only) and killed when
//! the [`PrivateBus`] is dropped. Fake services run on threads with zbus's
//! blocking API ([`PrivateBus::blocking_connection`]) or on the test's loop;
//! the code under test connects with [`PrivateBus::connect`] (or
//! [`Bus::connect_address`] with [`PrivateBus::address`]). A second
//! `PrivateBus` stands in for the system bus.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hypertk_core::testing::ShortTempDir;

use crate::bus::Bus;
use crate::error::Error;

/// How long the daemon may take to listen.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// A private message bus for one test.
#[derive(Debug)]
pub struct PrivateBus {
    child: Child,
    address: String,
    socket: PathBuf,
    // Dropped last: the socket lives in it.
    _dir: ShortTempDir,
}

/// `dbus-daemon` in `PATH`, if any.
fn find_daemon() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("dbus-daemon"))
        .find(|candidate| candidate.is_file())
}

impl PrivateBus {
    /// Starts a daemon; `tag` (1 to 8 bytes of `[a-z0-9]`) names the
    /// directory. `None`, after printing "skipped: dbus-daemon not found",
    /// when `dbus-daemon` is not in `PATH`; other failures panic (tests).
    pub fn start(tag: &str) -> Option<PrivateBus> {
        let Some(daemon) = find_daemon() else {
            eprintln!("skipped: dbus-daemon not found");
            return None;
        };
        Some(PrivateBus::start_with(&daemon, tag).expect("start a private dbus-daemon"))
    }

    fn start_with(daemon: &Path, tag: &str) -> io::Result<PrivateBus> {
        let dir = ShortTempDir::new(tag)?;
        let socket = dir.path().join("bus");
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
                socket.display()
            ),
        )?;
        let child = Command::new(daemon)
            .arg(format!("--config-file={}", config.display()))
            .arg("--nofork")
            .arg("--nopidfile")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut bus = PrivateBus {
            child,
            address: format!("unix:path={}", socket.display()),
            socket,
            _dir: dir,
        };
        let deadline = Instant::now() + START_TIMEOUT;
        while UnixStream::connect(&bus.socket).is_err() {
            if let Some(status) = bus.child.try_wait()? {
                return Err(io::Error::other(format!("dbus-daemon exited: {status}")));
            }
            if Instant::now() > deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "dbus-daemon did not listen within 10 s",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(bus)
    }

    /// The bus's D-Bus address (`unix:path=/tmp/htk-.../bus`).
    pub fn address(&self) -> &str {
        &self.address
    }

    /// A new connection on the thread's event loop.
    pub async fn connect(&self) -> Result<Bus, Error> {
        Bus::connect_address(&self.address).await
    }

    /// A blocking connection for a fake service on another thread (zbus's
    /// internal executor thread drives it).
    pub fn blocking_connection(&self) -> Result<zbus::blocking::Connection, Error> {
        Ok(zbus::blocking::connection::Builder::address(self.address.as_str())?.build()?)
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
