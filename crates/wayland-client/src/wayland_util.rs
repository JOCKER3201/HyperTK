// Ported from libwayland 1.26.0 (MIT):
//   src/wayland-util.c (wl_map, wl_log, wl_abort, wl_log_stderr_handler)
//   src/wayland-private.h (WL_MAP_*, WL_SERVER_ID_START, enum wl_map_entry_flags)
// See LICENSES/MIT-wayland.txt.
//
// PORT: only the client side of wl_map is used, but the map keeps both sides as upstream.
// PORT: `union map_entry` (a tagged pointer) becomes `MapEntry<T>`; the free bit is the enum tag.
// PORT: wl_array, wl_list and wl_interface_equal live elsewhere (Vec, Vec, Interface's PartialEq).
// PORT: the log handler receives the formatted message instead of a format string and va_list.
// PORT: the default handler writes to the `log` crate (HyperTK's logging rule), not to stderr.

use std::io;
use std::sync::{Arc, RwLock};

use rustix::io::Errno;

/// `WL_MAP_SERVER_SIDE`.
pub(crate) const WL_MAP_SERVER_SIDE: u32 = 0;
/// `WL_MAP_CLIENT_SIDE`.
pub(crate) const WL_MAP_CLIENT_SIDE: u32 = 1;
/// `WL_SERVER_ID_START`: the first id of objects the server creates.
pub const WL_SERVER_ID_START: u32 = 0xff00_0000;
/// `WL_MAP_MAX_OBJECTS`.
pub(crate) const WL_MAP_MAX_OBJECTS: u32 = 0x00f0_0000;

/// `WL_MAP_ENTRY_ZOMBIE` (client side only; `WL_MAP_ENTRY_LEGACY` shares
/// the bit on the server side).
pub(crate) const WL_MAP_ENTRY_ZOMBIE: u32 = 1 << 0;

/// Port of `union map_entry`.
#[derive(Clone)]
enum MapEntry<T> {
    /// `map_entry_is_free`: the entry holds the next free index (`next`).
    Free { next: u32 },
    /// A used entry: `map_entry_get_data` and `map_entry_get_flags`.
    Used { data: Option<T>, flags: u32 },
}

/// Port of `struct wl_map`.
pub(crate) struct Map<T> {
    client_entries: Vec<MapEntry<T>>,
    server_entries: Vec<MapEntry<T>>,
    side: u32,
    free_list: u32,
}

impl<T: Clone> Map<T> {
    /// Port of `wl_map_init`.
    pub(crate) fn init(side: u32) -> Map<T> {
        Map {
            client_entries: Vec::new(),
            server_entries: Vec::new(),
            side,
            free_list: 0,
        }
    }

    /// Which side's ids `insert_new` hands out (`map->side`).
    pub(crate) fn side(&self) -> u32 {
        self.side
    }

    /// Port of `wl_map_release`.
    pub(crate) fn release(&mut self) {
        let client = std::mem::take(&mut self.client_entries);
        let server = std::mem::take(&mut self.server_entries);
        self.free_list = 0;
        drop(client);
        drop(server);
    }

    /// Port of `wl_map_insert_new`. Returns the new id, or `Err(ENOSPC)`
    /// (upstream: 0 with errno set).
    pub(crate) fn insert_new(&mut self, flags: u32, data: Option<T>) -> io::Result<u32> {
        let (entries, base) = if self.side == WL_MAP_CLIENT_SIDE {
            (&mut self.client_entries, 0)
        } else {
            (&mut self.server_entries, WL_SERVER_ID_START)
        };

        let count = if self.free_list != 0 {
            let index = (self.free_list >> 1) as usize;
            let MapEntry::Free { next } = entries[index] else {
                // PORT: upstream reads `next` from whatever the entry holds.
                wl_abort("wl_map free list points at a used entry\n");
            };
            self.free_list = next;
            index
        } else {
            entries.push(MapEntry::Used {
                data: None,
                flags: 0,
            });
            entries.len() - 1
        };

        // wl_array only grows, so if we have too many objects at
        // this point there's no way to clean up. We could be more
        // pro-active about trying to avoid this allocation, but
        // it doesn't really matter because at this point there is
        // nothing to be done but disconnect the client and delete
        // the whole array either way.
        if count as u32 > WL_MAP_MAX_OBJECTS {
            // entry->data is freshly malloced garbage, so we'd
            // better make it a NULL so wl_map_for_each doesn't
            // dereference it later.
            entries[count] = MapEntry::Used {
                data: None,
                flags: 0,
            };
            return Err(Errno::NOSPC.into());
        }
        entries[count] = MapEntry::Used {
            data,
            flags: flags & 0x1,
        };

        Ok(count as u32 + base)
    }

    /// Port of `wl_map_insert_at`.
    pub(crate) fn insert_at(&mut self, flags: u32, i: u32, data: Option<T>) -> io::Result<()> {
        let (entries, i) = if i < WL_SERVER_ID_START {
            (&mut self.client_entries, i)
        } else {
            (&mut self.server_entries, i - WL_SERVER_ID_START)
        };

        if i > WL_MAP_MAX_OBJECTS {
            return Err(Errno::NOSPC.into());
        }

        let count = entries.len() as u32;
        if count < i {
            return Err(Errno::INVAL.into());
        }

        if count == i {
            entries.push(MapEntry::Used {
                data: None,
                flags: 0,
            });
        }

        // PORT: `start[i].data = data; start[i].next |= flags << 1` replaces the word, then sets the flag.
        entries[i as usize] = MapEntry::Used {
            data,
            flags: flags & 0x1,
        };

        Ok(())
    }

    /// Port of `wl_map_reserve_new`.
    pub(crate) fn reserve_new(&mut self, i: u32) -> io::Result<()> {
        let (entries, i) = if i < WL_SERVER_ID_START {
            if self.side == WL_MAP_CLIENT_SIDE {
                return Err(Errno::INVAL.into());
            }
            (&mut self.client_entries, i)
        } else {
            if self.side == WL_MAP_SERVER_SIDE {
                return Err(Errno::INVAL.into());
            }
            (&mut self.server_entries, i - WL_SERVER_ID_START)
        };

        if i > WL_MAP_MAX_OBJECTS {
            return Err(Errno::NOSPC.into());
        }

        let count = entries.len() as u32;
        if count < i {
            return Err(Errno::INVAL.into());
        }

        if count == i {
            entries.push(MapEntry::Used {
                data: None,
                flags: 0,
            });
        } else {
            // PORT: upstream tests `data != NULL` on the raw word, so a free entry counts as taken.
            match &entries[i as usize] {
                MapEntry::Used { data: None, .. } => {}
                _ => return Err(Errno::INVAL.into()),
            }
        }

        Ok(())
    }

    /// Port of `wl_map_remove`.
    pub(crate) fn remove(&mut self, i: u32) {
        let (entries, i) = if i < WL_SERVER_ID_START {
            if self.side == WL_MAP_SERVER_SIDE {
                return;
            }
            (&mut self.client_entries, i)
        } else {
            if self.side == WL_MAP_CLIENT_SIDE {
                return;
            }
            (&mut self.server_entries, i - WL_SERVER_ID_START)
        };

        let old = std::mem::replace(
            &mut entries[i as usize],
            MapEntry::Free {
                next: self.free_list,
            },
        );
        self.free_list = (i << 1) | 1;
        drop(old);
    }

    fn entry(&self, i: u32) -> Option<&MapEntry<T>> {
        if i < WL_SERVER_ID_START {
            self.client_entries.get(i as usize)
        } else {
            self.server_entries.get((i - WL_SERVER_ID_START) as usize)
        }
    }

    /// Port of `wl_map_lookup`.
    pub(crate) fn lookup(&self, i: u32) -> Option<T> {
        match self.entry(i) {
            Some(MapEntry::Used { data, .. }) => data.clone(),
            _ => None,
        }
    }

    /// Port of `wl_map_lookup_flags`.
    pub(crate) fn lookup_flags(&self, i: u32) -> u32 {
        match self.entry(i) {
            Some(MapEntry::Used { flags, .. }) => *flags,
            _ => 0,
        }
    }

    /// Whether entry `i` is in use (neither free nor past the end), even
    /// when it holds no data. No upstream counterpart (`!map_entry_is_free`).
    pub(crate) fn is_used(&self, i: u32) -> bool {
        matches!(self.entry(i), Some(MapEntry::Used { .. }))
    }

    /// Port of `wl_map_for_each` (`for_each_helper` over both sides). The
    /// callback gets the data and the flags and returns whether to go on
    /// (`WL_ITERATOR_CONTINUE`).
    pub(crate) fn for_each(&self, mut func: impl FnMut(&T, u32) -> bool) {
        let mut ret = true;
        for entry in &self.client_entries {
            if let MapEntry::Used {
                data: Some(data),
                flags,
            } = entry
            {
                ret = func(data, *flags);
                if !ret {
                    break;
                }
            }
        }
        if ret {
            for entry in &self.server_entries {
                if let MapEntry::Used {
                    data: Some(data),
                    flags,
                } = entry
                    && !func(data, *flags)
                {
                    break;
                }
            }
        }
    }
}

/// A log handler (`wl_log_func_t`), given the formatted message (with
/// libwayland's trailing newline).
pub type LogHandler = Arc<dyn Fn(&str) + Send + Sync>;

/// `wl_log_handler`: `None` is `wl_log_stderr_handler`'s counterpart.
static WL_LOG_HANDLER: RwLock<Option<LogHandler>> = RwLock::new(None);

/// Port of `wl_log_set_handler_client`. `None` restores the default
/// handler, which hands the message to the `log` crate.
pub fn log_set_handler_client(handler: Option<LogHandler>) {
    let old = match WL_LOG_HANDLER.write() {
        Ok(mut h) => std::mem::replace(&mut *h, handler),
        Err(poisoned) => std::mem::replace(&mut *poisoned.into_inner(), handler),
    };
    drop(old);
}

/// Port of `wl_log_stderr_handler`.
fn wl_log_default_handler(message: &str) {
    log::warn!(target: "hypertk_wayland_client", "{}", message.trim_end());
}

/// Port of `wl_log`.
pub(crate) fn wl_log(message: &str) {
    let handler = match WL_LOG_HANDLER.read() {
        Ok(h) => h.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    match handler {
        Some(h) => h(message),
        None => wl_log_default_handler(message),
    }
}

/// Port of `wl_abort`.
pub(crate) fn wl_abort(message: &str) -> ! {
    wl_log(message);
    std::process::abort();
}

#[cfg(test)]
mod tests {
    // Client-side cases of libwayland's tests/map-test.c.
    use super::*;

    #[test]
    fn insert_new_reuses_removed_ids_last_in_first_out() {
        let mut map: Map<u32> = Map::init(WL_MAP_CLIENT_SIDE);
        map.insert_at(0, 0, None).unwrap();
        let a = map.insert_new(0, Some(10)).unwrap();
        let b = map.insert_new(0, Some(20)).unwrap();
        let c = map.insert_new(0, Some(30)).unwrap();
        assert_eq!((a, b, c), (1, 2, 3));
        map.remove(a);
        map.remove(c);
        assert_eq!(map.lookup(a), None);
        assert!(!map.is_used(c));
        assert_eq!(map.insert_new(0, Some(40)).unwrap(), c);
        assert_eq!(map.insert_new(0, Some(50)).unwrap(), a);
        assert_eq!(map.insert_new(0, Some(60)).unwrap(), 4);
        assert_eq!(map.lookup(b), Some(20));
        assert_eq!(map.lookup(c), Some(40));
    }

    #[test]
    fn flags_and_zombies() {
        let mut map: Map<u32> = Map::init(WL_MAP_CLIENT_SIDE);
        map.insert_at(0, 0, None).unwrap();
        let id = map.insert_new(0, Some(1)).unwrap();
        assert_eq!(map.lookup_flags(id), 0);
        map.insert_at(WL_MAP_ENTRY_ZOMBIE, id, None).unwrap();
        assert_eq!(map.lookup_flags(id), WL_MAP_ENTRY_ZOMBIE);
        assert_eq!(map.lookup(id), None);
        assert!(map.is_used(id));
        map.insert_at(0, id, Some(2)).unwrap();
        assert_eq!(map.lookup_flags(id), 0, "insert_at replaces the flags");
    }

    #[test]
    fn server_ids_on_the_client_side() {
        let mut map: Map<u32> = Map::init(WL_MAP_CLIENT_SIDE);
        assert_eq!(
            map.reserve_new(5).unwrap_err().raw_os_error(),
            Some(Errno::INVAL.raw_os_error()),
            "a client id is not a valid new id from the server"
        );
        map.reserve_new(WL_SERVER_ID_START).unwrap();
        assert!(
            map.reserve_new(WL_SERVER_ID_START + 2).is_err(),
            "server ids come in order"
        );
        map.insert_at(0, WL_SERVER_ID_START, Some(7)).unwrap();
        assert!(map.reserve_new(WL_SERVER_ID_START).is_err(), "taken");
        assert_eq!(map.lookup(WL_SERVER_ID_START), Some(7));
        map.remove(WL_SERVER_ID_START);
        assert_eq!(
            map.lookup(WL_SERVER_ID_START),
            Some(7),
            "the client never removes server ids"
        );
        assert!(map.insert_at(0, WL_MAP_MAX_OBJECTS + 1, None).is_err());
    }

    #[test]
    fn for_each_skips_empty_and_free_entries() {
        let mut map: Map<u32> = Map::init(WL_MAP_CLIENT_SIDE);
        map.insert_at(0, 0, None).unwrap();
        for v in 1..=4 {
            map.insert_new(0, Some(v)).unwrap();
        }
        map.remove(2);
        map.insert_at(WL_MAP_ENTRY_ZOMBIE, 3, None).unwrap();
        let mut seen = Vec::new();
        map.for_each(|v, _| {
            seen.push(*v);
            true
        });
        assert_eq!(seen, vec![1, 4]);
        let mut first = Vec::new();
        map.for_each(|v, _| {
            first.push(*v);
            false
        });
        assert_eq!(first, vec![1]);
    }
}
