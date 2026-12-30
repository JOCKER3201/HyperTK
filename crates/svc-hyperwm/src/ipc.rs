//! HyperTK, no upstream counterpart: the request socket, written from
//! HyperWM's `crates/compositor/src/ipc/s1/s1.rs` (request parsing, flags,
//! batches) and `unix.rs` (framing, limits, timeouts).

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_io::{Async, Timer};
use futures_lite::future;
use futures_lite::io::{AsyncReadExt, AsyncWriteExt};
use serde::de::DeserializeOwned;

use crate::model::{Client, Devices, Layer, Monitor, OptionValue, Workspace, WorkspaceRule};

/// How long a request may take before it fails with `TimedOut` (HyperWM
/// itself drops a connection that sends nothing for 5 s).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest request HyperWM accepts (`REQUEST_LIMIT` in its `unix.rs`).
const REQUEST_LIMIT: usize = 1024 * 1024;

/// The first line of a batch request (`BATCH_TOKEN` in `s1.rs`).
const BATCH_TOKEN: &str = "[[BATCH]]";

/// What separates the replies of a batch (`BATCH_DELIMITER` in `s1.rs`).
const BATCH_DELIMITER: &str = "\n\n\n";

/// The two sockets of one compositor instance.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SocketPaths {
    /// `<instance>/.socket.sock`
    pub request: PathBuf,
    /// `<instance>/.socket2.sock`
    pub events: PathBuf,
}

impl SocketPaths {
    /// The sockets in an instance directory.
    pub fn in_dir(instance_dir: &Path) -> SocketPaths {
        SocketPaths {
            request: instance_dir.join(".socket.sock"),
            events: instance_dir.join(".socket2.sock"),
        }
    }

    /// `$XDG_RUNTIME_DIR/hyperwm/$HYPERWM_INSTANCE_SIGNATURE/`, or
    /// `/run/user/<uid>/hyperwm/$HYPERWM_INSTANCE_SIGNATURE/` when
    /// `XDG_RUNTIME_DIR` is unset (hyperctl's fallback, with this process's
    /// real user id). `None` when the signature is unset or empty, and when
    /// `XDG_RUNTIME_DIR` is set but empty: HyperWM refuses to start with an
    /// empty value (crates/compositor/src/main.rs), so no instance can live
    /// there. hyperctl would look under `/hyperwm` instead.
    pub fn from_env() -> Option<SocketPaths> {
        SocketPaths::from_lookup(|name| std::env::var_os(name))
    }

    /// [`SocketPaths::from_env`] with another environment lookup (the
    /// fallback still uses this process's real user id).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Option<SocketPaths> {
        SocketPaths::from_lookup_with_uid(lookup, rustix::process::getuid().as_raw())
    }

    /// [`SocketPaths::from_lookup`] with the user id of the
    /// `/run/user/<uid>/hyperwm` fallback given.
    pub fn from_lookup_with_uid(
        lookup: impl Fn(&str) -> Option<OsString>,
        uid: u32,
    ) -> Option<SocketPaths> {
        let signature = lookup("HYPERWM_INSTANCE_SIGNATURE").filter(|value| !value.is_empty())?;
        let runtime_dir = match lookup("XDG_RUNTIME_DIR") {
            Some(value) if value.is_empty() => return None,
            Some(value) => PathBuf::from(value),
            None => PathBuf::from(format!("/run/user/{uid}")),
        };
        let instance_dir = runtime_dir.join("hyperwm").join(signature);
        Some(SocketPaths::in_dir(&instance_dir))
    }

    /// The instance directory (the sockets' parent).
    pub fn instance_dir(&self) -> Option<&Path> {
        self.request.parent()
    }
}

/// Why a request failed.
#[derive(Debug)]
pub enum IpcError {
    /// Connecting, writing, reading or the timeout.
    Io(io::Error),
    /// A `j/` reply that is not the expected JSON.
    Json(serde_json::Error),
    /// The compositor's text answer to a request it refused (`unknown
    /// request`, `no such option`, a dispatcher's error text, anything but
    /// `ok` for `dispatch`).
    Command(String),
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcError::Io(error) => write!(f, "hyperwm ipc: {error}"),
            IpcError::Json(error) => write!(f, "hyperwm ipc reply: {error}"),
            IpcError::Command(reply) => write!(f, "hyperwm refused: {reply}"),
        }
    }
}

impl std::error::Error for IpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IpcError::Io(error) => Some(error),
            IpcError::Json(error) => Some(error),
            IpcError::Command(_) => None,
        }
    }
}

impl From<io::Error> for IpcError {
    fn from(error: io::Error) -> IpcError {
        IpcError::Io(error)
    }
}

impl From<serde_json::Error> for IpcError {
    fn from(error: serde_json::Error) -> IpcError {
        IpcError::Json(error)
    }
}

/// Requests over the request socket: one connection per request (write the
/// request in one piece, read the reply to EOF), non-blocking through
/// `async_io::Async<UnixStream>`. `Send + Sync`, cheap to clone.
#[derive(Clone, Debug)]
pub struct Ipc {
    paths: SocketPaths,
}

impl Ipc {
    /// A client of these sockets (nothing is connected yet).
    pub fn new(paths: SocketPaths) -> Ipc {
        Ipc { paths }
    }

    /// The sockets.
    pub fn paths(&self) -> &SocketPaths {
        &self.paths
    }

    /// Sends `command` as is (flags included, e.g. `j/clients`) and returns
    /// the reply text, within [`REQUEST_TIMEOUT`].
    pub async fn request(&self, command: &str) -> io::Result<String> {
        if command.len() > REQUEST_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "request longer than HyperWM accepts (1 MiB)",
            ));
        }
        let exchange = exchange(&self.paths.request, command.as_bytes());
        let timeout = async {
            Timer::after(REQUEST_TIMEOUT).await;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "hyperwm did not answer in time",
            ))
        };
        future::or(exchange, timeout).await
    }

    /// `j/<command>` parsed as JSON.
    pub async fn request_json<T: DeserializeOwned>(&self, command: &str) -> Result<T, IpcError> {
        let reply = self.request(&format!("j/{command}")).await?;
        parse_json_reply(&reply)
    }

    /// `[[BATCH]]` with the commands joined by `;` (a `;` or `\` inside a
    /// command escaped with `\`); the reply split on `"\n\n\n"`, one string
    /// per command.
    pub async fn batch(&self, commands: &[&str]) -> io::Result<Vec<String>> {
        let reply = self.request(&batch_request(commands)).await?;
        Ok(split_batch_reply(&reply))
    }

    /// `j/monitors` or `j/monitors all`.
    pub async fn monitors(&self, all: bool) -> Result<Vec<Monitor>, IpcError> {
        self.request_json(if all { "monitors all" } else { "monitors" })
            .await
    }

    /// `j/workspaces`.
    pub async fn workspaces(&self) -> Result<Vec<Workspace>, IpcError> {
        self.request_json("workspaces").await
    }

    /// `j/activeworkspace`.
    pub async fn active_workspace(&self) -> Result<Workspace, IpcError> {
        self.request_json("activeworkspace").await
    }

    /// `j/clients`.
    pub async fn clients(&self) -> Result<Vec<Client>, IpcError> {
        self.request_json("clients").await
    }

    /// `j/activewindow` (`{}` is `None`).
    pub async fn active_window(&self) -> Result<Option<Client>, IpcError> {
        let reply = self.request("j/activewindow").await?;
        parse_active_window(&reply)
    }

    /// `j/layers`, flattened.
    pub async fn layers(&self) -> Result<Vec<Layer>, IpcError> {
        let reply = self.request("j/layers").await?;
        parse_layers(&reply)
    }

    /// `j/devices`.
    pub async fn devices(&self) -> Result<Devices, IpcError> {
        let reply = self.request("j/devices").await?;
        parse_devices(&reply)
    }

    /// `j/workspacerules`.
    pub async fn workspace_rules(&self) -> Result<Vec<WorkspaceRule>, IpcError> {
        self.request_json("workspacerules").await
    }

    /// `j/getoption NAME` (`no such option` is `IpcError::Command`).
    pub async fn get_option(&self, name: &str) -> Result<OptionValue, IpcError> {
        let reply = self.request(&format!("j/getoption {name}")).await?;
        parse_option(&reply)
    }

    /// `j/locked`.
    pub async fn locked(&self) -> Result<bool, IpcError> {
        let reply = self.request("j/locked").await?;
        parse_locked(&reply)
    }

    /// `j/submap` (`default` for the default submap).
    pub async fn submap(&self) -> Result<String, IpcError> {
        let reply = self.request("j/submap").await?;
        parse_json_reply(&reply)
    }

    /// `j/version`, unparsed beyond JSON.
    pub async fn version(&self) -> Result<serde_json::Value, IpcError> {
        self.request_json("version").await
    }

    /// `dispatch NAME ARGUMENT`, HyperWM's classic syntax: `args` is the
    /// dispatcher's name, then after the first space its argument as one
    /// string (`workspace 2`, `exec kitty`, `movefocus l`). The reply is
    /// `ok` on success, otherwise the dispatcher's error text, which comes
    /// back as `IpcError::Command`.
    ///
    /// HyperWM keeps its settings in `hyperwm.lua` (and its `.d/` modules);
    /// `keyword` sets run-time values over them that are never saved, and
    /// `eval` runs Lua in its engine (HyperWM's docs/KEYWORD.md and
    /// docs/SCRIPTING.md), both through [`Ipc::request`].
    pub async fn dispatch(&self, args: &str) -> Result<(), IpcError> {
        let reply = self.request(&format!("dispatch {args}")).await?;
        parse_ok_reply(&reply)
    }
}

/// One request on its own connection: connect, write it in one piece, read
/// the reply until the compositor closes the connection.
async fn exchange(path: &Path, request: &[u8]) -> io::Result<String> {
    let mut stream = Async::<UnixStream>::connect(path).await?;
    stream.write_all(request).await?;
    stream.flush().await?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await?;
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

/// The text of a batch request: `;` and `\` inside a command are escaped
/// with a backslash (`dispatch_batch` in `s1.rs`).
pub(crate) fn batch_request(commands: &[&str]) -> String {
    let mut request = String::from(BATCH_TOKEN);
    for (index, command) in commands.iter().enumerate() {
        if index > 0 {
            request.push(';');
        }
        for c in command.chars() {
            if c == ';' || c == '\\' {
                request.push('\\');
            }
            request.push(c);
        }
    }
    request
}

/// The replies of a batch, split at the first `"\n\n\n"` each time.
pub(crate) fn split_batch_reply(reply: &str) -> Vec<String> {
    reply.split(BATCH_DELIMITER).map(str::to_owned).collect()
}

/// Whether the reply is JSON by its first character (the compositor's text
/// answers, `unknown request` and the like, start with a letter).
fn looks_like_json(reply: &str) -> bool {
    matches!(
        reply.trim_start().as_bytes().first(),
        Some(b'{' | b'[' | b'"')
    )
}

/// A `j/` reply as `T`: a reply that is not JSON at all is the compositor's
/// refusal ([`IpcError::Command`]).
pub(crate) fn parse_json_reply<T: DeserializeOwned>(reply: &str) -> Result<T, IpcError> {
    match serde_json::from_str(reply) {
        Ok(value) => Ok(value),
        Err(error) if looks_like_json(reply) => Err(IpcError::Json(error)),
        Err(_) => Err(IpcError::Command(reply.trim().to_owned())),
    }
}

/// The reply of `j/activewindow`: `{}` without a window.
pub(crate) fn parse_active_window(reply: &str) -> Result<Option<Client>, IpcError> {
    let value: serde_json::Value = parse_json_reply(reply)?;
    if value.as_object().is_some_and(|object| object.is_empty()) {
        return Ok(None);
    }
    Ok(Some(serde_json::from_value(value)?))
}

/// The reply of `j/layers`.
pub(crate) fn parse_layers(reply: &str) -> Result<Vec<Layer>, IpcError> {
    if !looks_like_json(reply) {
        return Err(IpcError::Command(reply.trim().to_owned()));
    }
    Ok(Layer::parse_reply(reply)?)
}

/// The reply of `j/devices`.
pub(crate) fn parse_devices(reply: &str) -> Result<Devices, IpcError> {
    if !looks_like_json(reply) {
        return Err(IpcError::Command(reply.trim().to_owned()));
    }
    Ok(Devices::parse_reply(reply)?)
}

/// The reply of `j/getoption`.
pub(crate) fn parse_option(reply: &str) -> Result<OptionValue, IpcError> {
    if !looks_like_json(reply) {
        return Err(IpcError::Command(reply.trim().to_owned()));
    }
    Ok(OptionValue::parse_reply(reply)?)
}

/// The reply of `j/locked`: `{"locked": BOOL}`.
pub(crate) fn parse_locked(reply: &str) -> Result<bool, IpcError> {
    #[derive(serde::Deserialize)]
    struct Locked {
        locked: bool,
    }
    Ok(parse_json_reply::<Locked>(reply)?.locked)
}

/// The reply of `dispatch`: `ok...` is success.
fn parse_ok_reply(reply: &str) -> Result<(), IpcError> {
    let reply = reply.trim();
    if reply.starts_with("ok") {
        Ok(())
    } else {
        Err(IpcError::Command(reply.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    /// `dispatch_batch` of `s1.rs`: the commands a batch request holds.
    fn decode_batch(request: &str) -> Vec<String> {
        let request: Vec<char> = request.strip_prefix(BATCH_TOKEN).unwrap().chars().collect();
        let mut commands = Vec::new();
        let mut current = String::new();
        let mut i = 0;
        while i <= request.len() {
            if i == request.len() || request[i] == ';' {
                commands.push(current.trim().to_owned());
                current.clear();
                i += 1;
                continue;
            }
            if request[i] == '\\' && i + 1 < request.len() && matches!(request[i + 1], '\\' | ';') {
                i += 1;
            }
            current.push(request[i]);
            i += 1;
        }
        commands
    }

    fn lookup(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn socket_paths_come_from_the_runtime_dir_and_the_signature() {
        let paths = SocketPaths::from_lookup(lookup(&[
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("HYPERWM_INSTANCE_SIGNATURE", "abc_123_456"),
        ]))
        .unwrap();
        assert_eq!(
            paths.request,
            Path::new("/run/user/1000/hyperwm/abc_123_456/.socket.sock")
        );
        assert_eq!(
            paths.events,
            Path::new("/run/user/1000/hyperwm/abc_123_456/.socket2.sock")
        );
        assert_eq!(
            paths.instance_dir(),
            Some(Path::new("/run/user/1000/hyperwm/abc_123_456"))
        );
    }

    #[test]
    fn socket_paths_need_a_non_empty_signature() {
        assert!(SocketPaths::from_lookup_with_uid(lookup(&[]), 1000).is_none());
        assert!(
            SocketPaths::from_lookup_with_uid(lookup(&[("XDG_RUNTIME_DIR", "/run/user/1")]), 1)
                .is_none()
        );
        assert!(
            SocketPaths::from_lookup_with_uid(
                lookup(&[
                    ("XDG_RUNTIME_DIR", "/run/user/1"),
                    ("HYPERWM_INSTANCE_SIGNATURE", ""),
                ]),
                1
            )
            .is_none()
        );
    }

    #[test]
    fn without_a_runtime_dir_the_sockets_are_under_run_user_uid() {
        // hyperctl's fallback (crates/ctl/src/environment.rs) applies only
        // when `XDG_RUNTIME_DIR` is unset.
        let paths = SocketPaths::from_lookup_with_uid(
            lookup(&[("HYPERWM_INSTANCE_SIGNATURE", "abc")]),
            4242,
        )
        .unwrap();
        assert_eq!(
            paths.request,
            Path::new("/run/user/4242/hyperwm/abc/.socket.sock")
        );
        assert_eq!(
            paths.events,
            Path::new("/run/user/4242/hyperwm/abc/.socket2.sock")
        );
    }

    #[test]
    fn an_empty_runtime_dir_gives_no_sockets() {
        // HyperWM refuses to start with an empty `XDG_RUNTIME_DIR`
        // (crates/compositor/src/main.rs), so there is no instance to find.
        assert!(
            SocketPaths::from_lookup_with_uid(
                lookup(&[
                    ("XDG_RUNTIME_DIR", ""),
                    ("HYPERWM_INSTANCE_SIGNATURE", "abc"),
                ]),
                4242
            )
            .is_none()
        );
    }

    #[test]
    fn a_batch_joins_commands_with_semicolons() {
        assert_eq!(
            batch_request(&["j/monitors", "j/clients"]),
            "[[BATCH]]j/monitors;j/clients"
        );
        assert_eq!(batch_request(&["j/version"]), "[[BATCH]]j/version");
    }

    #[test]
    fn a_batch_escapes_semicolons_and_backslashes() {
        let commands = [
            "dispatch exec a; b",
            r"dispatch exec printf c:\\d",
            "j/getoption general:gaps_out",
            r"dispatch exec echo a\;b",
        ];
        let request = batch_request(&commands);
        let expected = [
            r"[[BATCH]]dispatch exec a\; b",
            r"dispatch exec printf c:\\\\d",
            "j/getoption general:gaps_out",
            r"dispatch exec echo a\\\;b",
        ]
        .join(";");
        assert_eq!(request, expected);
        // What HyperWM's parser makes of it.
        assert_eq!(decode_batch(&request), commands);
    }

    #[test]
    fn batch_replies_are_split_at_triple_newlines() {
        assert_eq!(split_batch_reply("[]\n\n\n{}"), ["[]", "{}"]);
        assert_eq!(split_batch_reply("one"), ["one"]);
        assert_eq!(split_batch_reply("a\n\n\n\n\n\nc"), ["a", "", "c"]);
        // A reply with its own trailing newline: the first delimiter wins.
        assert_eq!(split_batch_reply("{}\n\n\n\n\n[]"), ["{}", "\n\n[]"]);
        // Fewer than three newlines do not split.
        assert_eq!(split_batch_reply("a\n\nb"), ["a\n\nb"]);
    }

    #[test]
    fn replies_that_are_not_json_are_refusals() {
        for reply in [
            "unknown request",
            "no such option",
            "unsafe state",
            "internal error",
        ] {
            match parse_json_reply::<Vec<Monitor>>(reply) {
                Err(IpcError::Command(text)) => assert_eq!(text, reply),
                other => panic!("{reply}: {other:?}"),
            }
        }
        match parse_json_reply::<Vec<Monitor>>("Err: bad\n") {
            Err(IpcError::Command(text)) => assert_eq!(text, "Err: bad"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn broken_json_is_a_json_error() {
        assert!(matches!(
            parse_json_reply::<Vec<Monitor>>("[{\"id\": "),
            Err(IpcError::Json(_))
        ));
        assert!(matches!(
            parse_json_reply::<Vec<Monitor>>("[{\"id\": 1}]"),
            Err(IpcError::Json(_))
        ));
    }

    #[test]
    fn the_active_window_may_be_empty() {
        assert!(matches!(parse_active_window("{}"), Ok(None)));
        assert!(matches!(parse_active_window("{}\n"), Ok(None)));
        assert!(matches!(
            parse_active_window("Invalid"),
            Err(IpcError::Command(_))
        ));
    }

    #[test]
    fn locked_and_submap_replies_parse() {
        assert!(!parse_locked("\n{\n    \"locked\": false\n}\n").unwrap());
        assert!(parse_locked("\n{\n    \"locked\": true\n}\n").unwrap());
        let submap: String = parse_json_reply("\"default\"\n").unwrap();
        assert_eq!(submap, "default");
        let submap: String = parse_json_reply("\"resize \\\"x\\\"\"\n").unwrap();
        assert_eq!(submap, "resize \"x\"");
    }

    #[test]
    fn only_ok_replies_are_success() {
        assert!(parse_ok_reply("ok").is_ok());
        assert!(parse_ok_reply("ok\n").is_ok());
        for reply in ["", "unknown request", "no such dispatcher", "Err: x"] {
            match parse_ok_reply(reply) {
                Err(IpcError::Command(text)) => assert_eq!(text, reply),
                other => panic!("{reply}: {other:?}"),
            }
        }
    }
}
