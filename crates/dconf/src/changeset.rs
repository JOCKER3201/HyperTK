//! HyperTK, no upstream counterpart: change sets (the payload of
//! `ca.desrt.dconf.Writer.Change`).

use std::collections::BTreeMap;

use hypertk_gvariant::{ByteOrder, Variant, VariantType};

use crate::engine::{is_dir, is_key, is_path};

/// The wire type of a change set.
const WIRE_TYPE: &str = "a{smv}";

/// A set of writes: key → value, or key or directory → reset.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Changeset {
    entries: BTreeMap<String, Option<Variant>>,
}

impl Changeset {
    /// An empty change set.
    pub fn new() -> Changeset {
        Changeset::default()
    }

    /// Sets a key.
    pub fn set(&mut self, key: &str, value: Variant) {
        self.entries.insert(key.to_owned(), Some(value));
    }

    /// Resets a key, or everything under a directory.
    pub fn reset(&mut self, path: &str) {
        self.entries.insert(path.to_owned(), None);
    }

    /// The entries, sorted by path.
    pub fn entries(&self) -> &BTreeMap<String, Option<Variant>> {
        &self.entries
    }

    /// Whether nothing changes.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The wire form: a GVariant `a{smv}` in native byte order, as
    /// `Change(ay)` takes it.
    pub fn serialize(&self) -> Vec<u8> {
        let entry_type = VariantType::new("{smv}").expect("valid type");
        let value_type = VariantType::new("v").expect("valid type");
        let entries = self
            .entries
            .iter()
            .map(|(path, value)| {
                Variant::DictEntry(
                    Box::new(Variant::String(path.clone())),
                    Box::new(Variant::Maybe(
                        value_type.clone(),
                        value
                            .as_ref()
                            .map(|v| Box::new(Variant::Variant(Box::new(v.clone())))),
                    )),
                )
            })
            .collect();
        Variant::Array(entry_type, entries).to_bytes(ByteOrder::NATIVE)
    }

    /// Reads the wire form; `None` when it is not a valid `a{smv}` of dconf
    /// paths.
    pub fn deserialize(bytes: &[u8]) -> Option<Changeset> {
        let ty = VariantType::new(WIRE_TYPE).expect("valid type");
        // GLib and we send the normal form; anything else is rejected
        // rather than read with defaults.
        if !Variant::is_normal_form(&ty, bytes, ByteOrder::NATIVE) {
            return None;
        }
        let Variant::Array(_, items) = Variant::from_bytes(&ty, bytes, ByteOrder::NATIVE) else {
            return None;
        };
        let mut changeset = Changeset::new();
        for item in items {
            let Variant::DictEntry(key, value) = item else {
                return None;
            };
            let Variant::String(path) = *key else {
                return None;
            };
            match *value {
                Variant::Maybe(_, Some(inner)) => {
                    let Variant::Variant(inner) = *inner else {
                        return None;
                    };
                    if !is_key(&path) {
                        return None;
                    }
                    changeset.set(&path, *inner);
                }
                Variant::Maybe(_, None) => {
                    if !is_path(&path) {
                        return None;
                    }
                    changeset.reset(&path);
                }
                _ => return None,
            }
        }
        Some(changeset)
    }

    /// The `Notify` description: the common prefix and the paths relative to
    /// it (`[""]` when the prefix is the only path), as dconf computes it.
    pub fn describe(&self) -> (String, Vec<String>) {
        let mut paths = self.entries.keys();
        let Some(first) = paths.next() else {
            return (String::new(), Vec::new());
        };
        if self.entries.len() == 1 {
            return (first.clone(), vec![String::new()]);
        }
        let mut common = first.len();
        for path in paths {
            common = first
                .bytes()
                .zip(path.bytes())
                .take(common)
                .take_while(|(a, b)| a == b)
                .count();
        }
        // Back to the last directory boundary (every path starts with '/').
        let prefix_len = first[..common].rfind('/').map_or(1, |i| i + 1);
        let prefix = first[..prefix_len].to_owned();
        let relative = self
            .entries
            .keys()
            .map(|path| path[prefix_len..].to_owned())
            .collect();
        (prefix, relative)
    }

    /// Applies the change set to a database's key → value map.
    pub fn apply(&self, database: &mut BTreeMap<String, Variant>) {
        for (path, value) in &self.entries {
            match value {
                Some(value) => {
                    database.insert(path.clone(), value.clone());
                }
                None if is_dir(path) => {
                    database.retain(|key, _| !key.starts_with(path.as_str()));
                }
                None => {
                    database.remove(path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(paths: &[&str]) -> (String, Vec<String>) {
        let mut changeset = Changeset::new();
        for path in paths {
            changeset.reset(path);
        }
        changeset.describe()
    }

    #[test]
    fn describe_finds_the_common_directory() {
        assert_eq!(describe(&[]), (String::new(), vec![]));
        assert_eq!(describe(&["/a/b"]), ("/a/b".into(), vec!["".into()]));
        assert_eq!(describe(&["/a/"]), ("/a/".into(), vec!["".into()]));
        assert_eq!(
            describe(&["/a/b/c", "/a/b/d"]),
            ("/a/b/".into(), vec!["c".into(), "d".into()])
        );
        assert_eq!(
            describe(&["/a/bc", "/a/bd"]),
            ("/a/".into(), vec!["bc".into(), "bd".into()])
        );
        assert_eq!(
            describe(&["/a/", "/a/x/y"]),
            ("/a/".into(), vec!["".into(), "x/y".into()])
        );
        assert_eq!(
            describe(&["/a", "/b"]),
            ("/".into(), vec!["a".into(), "b".into()])
        );
    }

    #[test]
    fn apply_sets_and_resets() {
        let mut db = BTreeMap::new();
        db.insert("/a/x".to_owned(), Variant::Int32(1));
        db.insert("/a/y/z".to_owned(), Variant::Int32(2));
        db.insert("/b".to_owned(), Variant::Int32(3));
        let mut changeset = Changeset::new();
        changeset.reset("/a/");
        changeset.set("/a/new", Variant::Boolean(true));
        changeset.reset("/b");
        changeset.set("/c", Variant::String("s".into()));
        changeset.apply(&mut db);
        let keys: Vec<&str> = db.keys().map(String::as_str).collect();
        assert_eq!(keys, ["/a/new", "/c"]);
    }
}
