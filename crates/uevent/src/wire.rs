// Clean-room libudev replacement: the two hotplug message formats on the
// NETLINK_KOBJECT_UEVENT socket. The kernel format is described in the
// kernel's sysfs and hotplug documentation; the udev daemon format was taken
// from observing its broadcasts. No upstream file is translated.

//! Hotplug message encoding and decoding.
//!
//! Kernel messages (multicast group [`KERNEL_GROUP`]) are
//! `ACTION@DEVPATH\0KEY=VALUE\0KEY=VALUE\0...`.
//!
//! udev daemon messages (multicast group [`UDEV_GROUP`]) start with a
//! 40-byte header followed by the same `KEY=VALUE\0` list:
//!
//! | offset | size | field |
//! |---|---|---|
//! | 0 | 8 | `"libudev\0"` |
//! | 8 | 4 | magic `0xfeedcafe`, big endian |
//! | 12 | 4 | header size, native endian |
//! | 16 | 4 | offset of the property list, native endian |
//! | 20 | 4 | length of the property list, native endian |
//! | 24 | 4 | subsystem hash, big endian (for kernel-side socket filters) |
//! | 28 | 4 | devtype hash, big endian |
//! | 32 | 8 | tag bloom filter, big endian |
//!
//! The hashes and the bloom filter only feed socket filters, which this crate
//! does not install (filtering happens after decoding); [`encode_udev`]
//! writes zeros there.

use std::collections::BTreeMap;

/// Multicast group of kernel uevents.
pub const KERNEL_GROUP: u32 = 1;
/// Multicast group of udev daemon events.
pub const UDEV_GROUP: u32 = 2;

/// Prefix of udev daemon messages.
pub const UDEV_PREFIX: &[u8; 8] = b"libudev\0";
/// Magic number of udev daemon messages.
pub const UDEV_MAGIC: u32 = 0xfeed_cafe;
/// Size of the udev daemon message header.
pub const UDEV_HEADER_SIZE: usize = 40;

fn parse_properties(data: &[u8]) -> BTreeMap<String, String> {
    let mut props = BTreeMap::new();
    for field in data.split(|&b| b == 0) {
        if field.is_empty() {
            continue;
        }
        let field = String::from_utf8_lossy(field);
        if let Some((k, v)) = field.split_once('=')
            && !k.is_empty()
        {
            props.insert(k.to_owned(), v.to_owned());
        }
    }
    props
}

/// Decodes a kernel uevent. Returns `None` unless the message has the
/// `ACTION@DEVPATH` header and carries `ACTION`, `DEVPATH` and `SUBSYSTEM`.
pub fn decode_kernel(buf: &[u8]) -> Option<BTreeMap<String, String>> {
    if buf.starts_with(UDEV_PREFIX) {
        return None;
    }
    let header_end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let header = std::str::from_utf8(&buf[..header_end]).ok()?;
    let (action, devpath) = header.split_once('@')?;
    if action.is_empty() || !devpath.starts_with('/') {
        return None;
    }
    let props = parse_properties(buf.get(header_end + 1..).unwrap_or(&[]));
    if props.get("ACTION").map(String::as_str) != Some(action)
        || props.get("DEVPATH").map(String::as_str) != Some(devpath)
    {
        return None;
    }
    props.contains_key("SUBSYSTEM").then_some(props)
}

fn read_u32_ne(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}

/// Decodes a udev daemon message. Returns `None` on a bad header or when
/// `ACTION`, `DEVPATH` or `SUBSYSTEM` is missing.
pub fn decode_udev(buf: &[u8]) -> Option<BTreeMap<String, String>> {
    if buf.len() < UDEV_HEADER_SIZE || !buf.starts_with(UDEV_PREFIX) {
        return None;
    }
    if u32::from_be_bytes(buf[8..12].try_into().ok()?) != UDEV_MAGIC {
        return None;
    }
    let offset = read_u32_ne(buf, 16)? as usize;
    let len = read_u32_ne(buf, 20)? as usize;
    let end = offset.checked_add(len)?;
    if offset < UDEV_HEADER_SIZE || end > buf.len() {
        return None;
    }
    let props = parse_properties(&buf[offset..end]);
    (props.contains_key("ACTION")
        && props.contains_key("DEVPATH")
        && props.contains_key("SUBSYSTEM"))
    .then_some(props)
}

fn encode_properties(out: &mut Vec<u8>, props: &[(&str, &str)]) {
    for (k, v) in props {
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
        out.push(0);
    }
}

fn find<'a>(props: &[(&'a str, &'a str)], key: &str) -> &'a str {
    props
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .unwrap_or("")
}

/// Encodes a kernel uevent; the header is built from `ACTION` and `DEVPATH`.
/// Used by tests and mock event sources.
pub fn encode_kernel(props: &[(&str, &str)]) -> Vec<u8> {
    let mut out = format!("{}@{}", find(props, "ACTION"), find(props, "DEVPATH")).into_bytes();
    out.push(0);
    encode_properties(&mut out, props);
    out
}

/// Encodes a udev daemon message. Used by tests and mock event sources.
pub fn encode_udev(props: &[(&str, &str)]) -> Vec<u8> {
    let mut list = Vec::new();
    encode_properties(&mut list, props);
    let mut out = Vec::with_capacity(UDEV_HEADER_SIZE + list.len());
    out.extend_from_slice(UDEV_PREFIX);
    out.extend_from_slice(&UDEV_MAGIC.to_be_bytes());
    out.extend_from_slice(&(UDEV_HEADER_SIZE as u32).to_ne_bytes());
    out.extend_from_slice(&(UDEV_HEADER_SIZE as u32).to_ne_bytes());
    out.extend_from_slice(&(list.len() as u32).to_ne_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&list);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROPS: &[(&str, &str)] = &[
        ("ACTION", "change"),
        ("DEVPATH", "/devices/pci0000:00/0000:00:02.0/drm/card0"),
        ("SUBSYSTEM", "drm"),
        ("HOTPLUG", "1"),
        ("SEQNUM", "42"),
    ];

    #[test]
    fn wire_kernel_roundtrip() {
        let msg = encode_kernel(PROPS);
        assert!(msg.starts_with(b"change@/devices/"));
        let p = decode_kernel(&msg).unwrap();
        assert_eq!(p["HOTPLUG"], "1");
        assert_eq!(p["SEQNUM"], "42");
        assert!(decode_udev(&msg).is_none());
    }

    #[test]
    fn wire_udev_roundtrip() {
        let msg = encode_udev(PROPS);
        assert_eq!(&msg[..8], UDEV_PREFIX);
        let p = decode_udev(&msg).unwrap();
        assert_eq!(p["SUBSYSTEM"], "drm");
        assert!(decode_kernel(&msg).is_none());
    }

    #[test]
    fn wire_rejects_malformed() {
        assert!(decode_kernel(b"").is_none());
        assert!(decode_kernel(b"garbage\0A=B\0").is_none());
        // Header and ACTION disagree.
        assert!(
            decode_kernel(b"add@/devices/x\0ACTION=remove\0DEVPATH=/devices/x\0SUBSYSTEM=x\0")
                .is_none()
        );
        // Missing SUBSYSTEM.
        assert!(decode_kernel(b"add@/devices/x\0ACTION=add\0DEVPATH=/devices/x\0").is_none());
        let mut bad = encode_udev(PROPS);
        bad[8] = 0;
        assert!(decode_udev(&bad).is_none());
        let mut short = encode_udev(PROPS);
        short.truncate(50);
        assert!(decode_udev(&short).is_none());
        assert!(decode_udev(b"libudev\0").is_none());
    }
}
