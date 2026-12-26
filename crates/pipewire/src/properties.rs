// Ported from PipeWire 1.6.12 (MIT):
//   spa/include/spa/utils/dict.h, src/pipewire/properties.h
// See LICENSES/MIT-pipewire.txt.
//
// PORT: an owned, ordered list of pairs instead of
// PORT: spa_dict's borrowed items and pw_properties' sorted copy.
//
// Owner: pipewire-protocol.

//! Properties: string keys and values, in the order they came.
//!
//! On the wire (`protocol-native.c`'s `push_dict`/`parse_dict_struct`) a
//! dict is a `Struct` of its own, nested in the message's struct: an `Int`
//! with the number of items followed by that many `String` key, `String`
//! value pairs (at most 1024, `MAX_DICT`); a NULL value is a `None` POD and
//! reads as an empty string here, as does a value starting with
//! `pointer:` (upstream hides pointers the same way).

/// Ordered properties; a later [`Properties::insert`] of an existing key
/// replaces its value in place. `Send + Sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Properties {
    items: Vec<(String, String)>,
}

impl Properties {
    /// Empty properties.
    pub fn new() -> Properties {
        Properties::default()
    }

    /// From pairs (later duplicates replace earlier values).
    pub fn from_pairs<K: Into<String>, V: Into<String>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Properties {
        let mut properties = Properties::new();
        for (key, value) in pairs {
            properties.insert(key, value);
        }
        properties
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// The value of `key` parsed as an integer (decimal, as
    /// `pw_properties_parse_int` reads them).
    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key)?.trim().parse().ok()
    }

    /// The value of `key` as a boolean (`true` or `1`, as
    /// `pw_properties_parse_bool`).
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key).map(|v| v == "true" || v == "1")
    }

    /// Sets `key` (replacing its value in place).
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        match self.items.iter_mut().find(|(k, _)| *k == key) {
            Some(item) => item.1 = value,
            None => self.items.push((key, value)),
        }
    }

    /// Removes `key`.
    pub fn remove(&mut self, key: &str) {
        self.items.retain(|(k, _)| k != key);
    }

    /// Merges `other` into these (its values win).
    pub fn update(&mut self, other: &Properties) {
        for (key, value) in other.iter() {
            self.insert(key, value);
        }
    }

    /// The pairs in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.items.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// The number of pairs.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
