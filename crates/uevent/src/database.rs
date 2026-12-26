// Clean-room libudev replacement: reader for the udev daemon's device
// database (`/run/udev/data`). The record format was taken from observing
// the files a running daemon writes. No upstream file is translated.

//! The udev daemon's device database.
//!
//! Each device the daemon has processed has a text file in
//! `<run>/data/` named after the device id ([`device_id`]). Every line is a
//! one-letter key, a colon and a value:
//!
//! | key | meaning |
//! |---|---|
//! | `E` | a property, `KEY=VALUE` |
//! | `S` | a symlink to the device node, relative to the device root |
//! | `L` | symlink priority |
//! | `G` | a tag |
//! | `Q` | a current tag |
//! | `I` | initialization time, microseconds on the monotonic clock |
//! | `W` | inotify watch handle |
//! | `V` | database format version |
//!
//! Unknown keys are ignored.

use std::collections::BTreeMap;
use std::path::Path;

/// One parsed database record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbEntry {
    /// `E:` lines.
    pub properties: BTreeMap<String, String>,
    /// `S:` lines, relative to the device root.
    pub devlinks: Vec<String>,
    /// `G:` lines.
    pub tags: Vec<String>,
    /// `Q:` lines.
    pub current_tags: Vec<String>,
    /// `I:` line.
    pub initialized_usec: Option<u64>,
    /// `L:` line.
    pub devlink_priority: Option<i32>,
}

/// Parses the text of one database record.
pub fn parse(text: &str) -> DbEntry {
    let mut entry = DbEntry::default();
    for line in text.lines() {
        let bytes = line.as_bytes();
        if bytes.len() < 2 || bytes[1] != b':' {
            continue;
        }
        let value = &line[2..];
        match bytes[0] {
            b'E' => {
                if let Some((k, v)) = value.split_once('=') {
                    entry.properties.insert(k.to_owned(), v.to_owned());
                }
            }
            b'S' => entry.devlinks.push(value.to_owned()),
            b'G' => entry.tags.push(value.to_owned()),
            b'Q' => entry.current_tags.push(value.to_owned()),
            b'I' => entry.initialized_usec = value.trim().parse().ok(),
            b'L' => entry.devlink_priority = value.trim().parse().ok(),
            _ => {}
        }
    }
    entry
}

/// Reads and parses the record at `path`.
pub fn read(path: &Path) -> Option<DbEntry> {
    let bytes = std::fs::read(path).ok()?;
    Some(parse(&String::from_utf8_lossy(&bytes)))
}

/// The database file name of a device: `c<major>:<minor>` for character
/// devices, `b<major>:<minor>` for block devices, `n<ifindex>` for network
/// interfaces, and `+<subsystem>:<sysname>` for everything else.
pub fn device_id(
    subsystem: Option<&str>,
    sysname: &str,
    major: u32,
    minor: u32,
    ifindex: Option<u32>,
) -> Option<String> {
    if major != 0 || minor != 0 {
        let kind = if subsystem == Some("block") { 'b' } else { 'c' };
        return Some(format!("{kind}{major}:{minor}"));
    }
    if let Some(index) = ifindex.filter(|&i| i > 0) {
        return Some(format!("n{index}"));
    }
    // A sysname with '/' is stored with '!' in sysfs and in the id.
    subsystem.map(|s| format!("+{s}:{}", sysname.replace('/', "!")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_parse_record() {
        let e = parse(
            "S:input/by-path/platform-i8042-serio-0-event-kbd\nL:0\nI:123456\nE:ID_INPUT=1\nE:ID_INPUT_KEYBOARD=1\nE:ID_SEAT=seat1\nE:EMPTY=\nG:seat\nG:uaccess\nQ:seat\nV:1\nbogus\n",
        );
        assert_eq!(
            e.properties.get("ID_SEAT").map(String::as_str),
            Some("seat1")
        );
        assert_eq!(e.properties.get("EMPTY").map(String::as_str), Some(""));
        assert_eq!(e.tags, vec!["seat", "uaccess"]);
        assert_eq!(e.current_tags, vec!["seat"]);
        assert_eq!(e.devlinks.len(), 1);
        assert_eq!(e.initialized_usec, Some(123456));
        assert_eq!(e.devlink_priority, Some(0));
    }

    #[test]
    fn database_device_ids() {
        assert_eq!(
            device_id(Some("drm"), "card0", 226, 0, None).as_deref(),
            Some("c226:0")
        );
        assert_eq!(
            device_id(Some("block"), "sda", 8, 0, None).as_deref(),
            Some("b8:0")
        );
        assert_eq!(
            device_id(Some("net"), "eth0", 0, 0, Some(2)).as_deref(),
            Some("n2")
        );
        assert_eq!(
            device_id(Some("input"), "input3", 0, 0, None).as_deref(),
            Some("+input:input3")
        );
        assert_eq!(
            device_id(Some("x"), "a/b", 0, 0, None).as_deref(),
            Some("+x:a!b")
        );
        assert_eq!(device_id(None, "x", 0, 0, None), None);
    }
}
