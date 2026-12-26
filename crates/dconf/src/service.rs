//! HyperTK, no upstream counterpart: the writer service (`ca.desrt.dconf`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hypertk_gvariant::Variant;
use hypertk_gvdb::{GvdbFile, TableBuilder};
use zbus::fdo::RequestNameFlags;
use zbus::fdo::RequestNameReply;
use zbus::message::Type as MessageType;

use crate::changeset::Changeset;
use crate::client::{Bus, bus_error};
use crate::engine::is_key;
use crate::paths::DconfPaths;
use crate::value;
use crate::{WRITER_BUS_NAME, WRITER_INTERFACE, WRITER_PATH_PREFIX};

/// How to run the service.
#[derive(Clone, Debug)]
pub struct ServiceOptions {
    /// The paths.
    pub paths: DconfPaths,
    /// The bus to own `ca.desrt.dconf` on.
    pub bus: Bus,
}

/// The introspection data of a writer object.
const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="ca.desrt.dconf.Writer">
    <method name="Init"/>
    <method name="Change">
      <arg name="blob" type="ay" direction="in"/>
      <arg name="tag" type="s" direction="out"/>
    </method>
    <signal name="Notify">
      <arg name="prefix" type="s"/>
      <arg name="changes" type="as"/>
      <arg name="tag" type="s"/>
    </signal>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect">
      <arg name="xml_data" type="s" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.DBus.Peer">
    <method name="Ping"/>
  </interface>
</node>
"#;

/// One database the service writes.
struct Writer {
    name: String,
    values: BTreeMap<String, Variant>,
}

impl Writer {
    /// Loads the current content of `<config_home>/dconf/<name>`.
    fn load(paths: &DconfPaths, name: &str) -> Writer {
        let mut values = BTreeMap::new();
        match GvdbFile::open(&paths.user_db(name)) {
            Ok(file) => {
                let root = file.root();
                for key in root.names() {
                    if !is_key(&key) {
                        continue;
                    }
                    if let Some(value) = root.value(&key).and_then(value::decode) {
                        values.insert(key, value);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("dconf service: starting {name} empty: {e}"),
        }
        Writer {
            name: name.to_owned(),
            values,
        }
    }

    /// Writes the database atomically and invalidates mapped copies.
    fn save(&self, paths: &DconfPaths) -> io::Result<()> {
        let path = paths.user_db(&self.name);
        if let Some(dir) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let mut table = TableBuilder::new();
        for (key, value) in &self.values {
            table.insert_path(key, value::encode(value));
        }
        hypertk_gvdb::write_file(&path, &table, false)?;
        invalidate(&paths.shm_flag(&self.name))
    }
}

/// Replaces the flag file with a fresh zeroed one and sets the old one, so
/// that every reader holding the old one re-opens the database and the new
/// flag.
fn invalidate(flag: &Path) -> io::Result<()> {
    let Some(dir) = flag.parent() else {
        return Ok(());
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let old = OpenOptions::new().write(true).open(flag).ok();
    let name = flag.file_name().map(|n| n.to_string_lossy().into_owned());
    let temporary = dir.join(format!(
        ".{}.{}.new",
        name.unwrap_or_default(),
        std::process::id()
    ));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&[0])?;
    }
    fs::rename(&temporary, flag)?;
    if let Some(old) = old {
        old.write_at(&[1], 0)?;
    }
    Ok(())
}

/// The service state on the message thread.
struct Service {
    paths: DconfPaths,
    connection: zbus::blocking::Connection,
    writers: BTreeMap<String, Writer>,
    unique_name: String,
    counter: u64,
}

impl Service {
    fn writer(&mut self, name: &str) -> &mut Writer {
        let paths = &self.paths;
        self.writers
            .entry(name.to_owned())
            .or_insert_with(|| Writer::load(paths, name))
    }

    fn handle(&mut self, message: &zbus::Message) -> zbus::Result<()> {
        if message.message_type() != MessageType::MethodCall {
            return Ok(());
        }
        let header = message.header();
        let path = header
            .path()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        let interface = header.interface().map(|i| i.as_str().to_owned());
        let member = header
            .member()
            .map(|m| m.as_str().to_owned())
            .unwrap_or_default();
        let Some(name) = path
            .strip_prefix(WRITER_PATH_PREFIX)
            .filter(|n| !n.is_empty() && !n.contains('/'))
            .map(str::to_owned)
        else {
            if member == "Ping"
                && interface
                    .as_deref()
                    .is_none_or(|i| i == "org.freedesktop.DBus.Peer")
            {
                return self.connection.reply(&header, &());
            }
            return self.connection.reply_dbus_error(
                &header,
                zbus::fdo::Error::UnknownObject(format!("no object at {path}")),
            );
        };
        match (interface.as_deref(), member.as_str()) {
            (Some(WRITER_INTERFACE) | None, "Init") => {
                let paths = self.paths.clone();
                let writer = self.writer(&name);
                if !paths.user_db(&name).exists()
                    && let Err(e) = writer.save(&paths)
                {
                    return self
                        .connection
                        .reply_dbus_error(&header, zbus::fdo::Error::IOError(e.to_string()));
                }
                self.connection.reply(&header, &())
            }
            (Some(WRITER_INTERFACE) | None, "Change") => {
                let bytes = match message.body().deserialize::<Vec<u8>>() {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        return self.connection.reply_dbus_error(
                            &header,
                            zbus::fdo::Error::InvalidArgs(e.to_string()),
                        );
                    }
                };
                let Some(changeset) = Changeset::deserialize(&bytes) else {
                    return self.connection.reply_dbus_error(
                        &header,
                        zbus::fdo::Error::InvalidArgs("invalid change set".into()),
                    );
                };
                self.counter += 1;
                let tag = format!("{}:{}", self.unique_name, self.counter);
                if !changeset.is_empty() {
                    let paths = self.paths.clone();
                    let writer = self.writer(&name);
                    let before = writer.values.clone();
                    changeset.apply(&mut writer.values);
                    if let Err(e) = writer.save(&paths) {
                        writer.values = before;
                        log::warn!("dconf service: cannot write {name}: {e}");
                        return self
                            .connection
                            .reply_dbus_error(&header, zbus::fdo::Error::IOError(e.to_string()));
                    }
                }
                self.connection.reply(&header, &tag)?;
                if !changeset.is_empty() {
                    let (prefix, paths) = changeset.describe();
                    self.connection.emit_signal(
                        None::<&str>,
                        path.as_str(),
                        WRITER_INTERFACE,
                        "Notify",
                        &(prefix, paths, tag),
                    )?;
                }
                Ok(())
            }
            (Some("org.freedesktop.DBus.Introspectable") | None, "Introspect") => {
                self.connection.reply(&header, &INTROSPECTION)
            }
            (Some("org.freedesktop.DBus.Peer") | None, "Ping") => {
                self.connection.reply(&header, &())
            }
            _ => self.connection.reply_dbus_error(
                &header,
                zbus::fdo::Error::UnknownMethod(format!(
                    "no method {}.{member}",
                    interface.unwrap_or_default()
                )),
            ),
        }
    }
}

/// Owns `ca.desrt.dconf` and serves `ca.desrt.dconf.Writer` at
/// `/ca/desrt/dconf/Writer/<name>` for any database name asked for:
/// `Init()`, `Change(ay changeset) → s tag` (apply, write the database with
/// `hypertk_gvdb::write_file`, set the invalidation flag, emit
/// `Notify(s prefix, as paths, s tag)`). Runs until `stop` is set (checked
/// at least every 100 ms) or the bus connection closes. Blocking; zbus's
/// blocking API.
pub fn run(options: ServiceOptions, stop: Option<Arc<AtomicBool>>) -> io::Result<()> {
    let connection = options.bus.connect()?;
    let unique_name = connection
        .unique_name()
        .map(|n| n.to_string())
        .unwrap_or_default();
    // Subscribe before owning the name so that no call is missed.
    let messages = zbus::blocking::MessageIterator::from(connection.clone());
    let reply = connection
        .request_name_with_flags(WRITER_BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .map_err(|e| match e {
            zbus::Error::NameTaken => io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("{WRITER_BUS_NAME} is already owned on this bus"),
            ),
            other => bus_error(other),
        })?;
    if !matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{WRITER_BUS_NAME} is already owned on this bus"),
        ));
    }
    log::info!("dconf service: serving {WRITER_BUS_NAME} as {unique_name}");

    let mut service = Service {
        paths: options.paths,
        connection: connection.clone(),
        writers: BTreeMap::new(),
        unique_name,
        counter: 0,
    };
    let handler = std::thread::Builder::new()
        .name("dconf-service".into())
        .spawn(move || {
            for message in messages {
                let message = match message {
                    Ok(message) => message,
                    Err(e) => {
                        log::warn!("dconf service: bus error: {e}");
                        break;
                    }
                };
                if let Err(e) = service.handle(&message) {
                    log::warn!("dconf service: cannot answer: {e}");
                }
            }
        })?;

    loop {
        if handler.is_finished() || connection.is_closed() {
            break;
        }
        if stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = connection.release_name(WRITER_BUS_NAME);
    let _ = connection.close();
    for _ in 0..40 {
        if handler.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if handler.is_finished() {
        let _ = handler.join();
    } else {
        log::warn!("dconf service: the message thread did not stop; detaching it");
    }
    Ok(())
}
