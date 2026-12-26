//! GVDB reader and writer: dconf databases and compiled GSettings schemas.
//!
//! HyperTK, no upstream counterpart: written from the GVDB file format
//! (GLib's gvdb is LGPL and is not read). The public interface is fixed in
//! docs/API.md, section 13.
//!
//! A GVDB file is a header (signature `GVariant`, version 0, root pointer),
//! hash tables (bloom filter, buckets, items with key, parent and value
//! pointers) and values. Values are GVariants serialised with type `v`; this
//! crate hands them out as bytes ([`ValueRef`]) and takes them as bytes, so
//! it depends on no GVariant crate (`hypertk-dconf` converts). Files written
//! by a machine of the other byte order are read byteswapped
//! ([`GvdbFile::byteswapped`]): their values are in the other byte order.
//!
//! Layout, all integers 32-bit little endian unless noted:
//!
//! - header (24 bytes): two signature words, version, options, root pointer
//!   (start, end). The signature words are native integers of the writing
//!   machine (bytes `GVariant` from a little-endian one, `raVGtnai` from a
//!   big-endian one) and say in which byte order the *values* are; the
//!   structure itself is little endian in both cases, as GLib's tools write
//!   and read it;
//! - hash table: `n_bloom_words` (low 27 bits; the top 5 bits are the bloom
//!   shift), `n_buckets`, the bloom words, the bucket starts (index of the
//!   first item of each bucket), then 24-byte items: hash, parent index
//!   (`u32::MAX` for none), key start, key size (16 bits), type (`v` value,
//!   `H` hash table, `L` list), one unused byte, value pointer;
//! - a key is stored relative to its parent's key; lookups compare it by
//!   walking the parent chain;
//! - a list is an array of item indices (the children of a dconf directory).
//!
//! Every read is bounds checked: a corrupt file reads as missing keys, never
//! as a panic. The only failure outside this crate's control is a mapped
//! file truncated in place by another process, which raises `SIGBUS` as
//! with any memory mapping (dconf and GLib replace files by rename, which is
//! safe).

#![deny(unsafe_op_in_unsafe_fn)]

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

mod map;

/// The signature words as native integers (`"GVar"`, `"iant"` in a
/// little-endian file).
const SIGNATURE: [u32; 2] = [0x7261_5647, 0x746e_6169];
const HEADER_SIZE: usize = 24;
const TABLE_HEADER_SIZE: usize = 8;
const ITEM_SIZE: usize = 24;
const NO_PARENT: u32 = u32::MAX;
/// The bloom shift GLib's writer puts in the (empty) bloom header.
const BLOOM_SHIFT: u32 = 5;

/// The GVDB hash: djb2 over the key's bytes taken as signed chars.
fn hash(key: &[u8]) -> u32 {
    key.iter().fold(5381u32, |h, &b| {
        h.wrapping_mul(33).wrapping_add(b as i8 as i32 as u32)
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

enum Storage {
    Owned(Vec<u8>),
    Mapped(map::Mapping),
}

/// An open GVDB file (memory-mapped read-only, or bytes in memory).
/// `Send + Sync`.
pub struct GvdbFile {
    storage: Storage,
    swapped: bool,
    root: (u32, u32),
}

impl GvdbFile {
    /// Maps a file and checks its header. A file replaced on disk later
    /// keeps its old content in this mapping (dconf replaces databases by
    /// rename).
    pub fn open(path: &Path) -> io::Result<GvdbFile> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < HEADER_SIZE as u64 {
            return Err(invalid("not a GVDB file: shorter than its header"));
        }
        let len = usize::try_from(len).map_err(|_| invalid("GVDB file too large"))?;
        GvdbFile::with_storage(Storage::Mapped(map::Mapping::new(&file, len)?))
    }

    /// Takes bytes and checks the header.
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<GvdbFile> {
        GvdbFile::with_storage(Storage::Owned(bytes))
    }

    fn with_storage(storage: Storage) -> io::Result<GvdbFile> {
        let mut file = GvdbFile {
            storage,
            swapped: false,
            root: (0, 0),
        };
        let b = file.bytes();
        if b.len() < HEADER_SIZE {
            return Err(invalid("not a GVDB file: shorter than its header"));
        }
        let word = |i: usize| u32::from_ne_bytes(b[i..i + 4].try_into().unwrap_or([0; 4]));
        let sig = [word(0), word(4)];
        let swapped = if sig == SIGNATURE {
            false
        } else if sig == [SIGNATURE[0].swap_bytes(), SIGNATURE[1].swap_bytes()] {
            true
        } else {
            return Err(invalid("not a GVDB file: bad signature"));
        };
        // Everything but the signature is little endian in both orders.
        let le = |i: usize| u32::from_le(word(i));
        if le(8) != 0 {
            return Err(invalid("unsupported GVDB version"));
        }
        let root = (le(16), le(20));
        file.swapped = swapped;
        file.root = root;
        Ok(file)
    }

    /// Whether the file is in the other byte order.
    pub fn byteswapped(&self) -> bool {
        self.swapped
    }

    /// The root hash table.
    pub fn root(&self) -> Table<'_> {
        Table {
            file: self,
            start: self.root.0,
            end: self.root.1,
        }
    }

    /// The whole file.
    pub fn bytes(&self) -> &[u8] {
        match &self.storage {
            Storage::Owned(v) => v,
            Storage::Mapped(m) => m.bytes(),
        }
    }

    /// The bytes of a pointer `(start, end)` if it lies inside the file and
    /// `start` is a multiple of `align`.
    fn region(&self, start: u32, end: u32, align: u32) -> Option<&[u8]> {
        if start > end || !start.is_multiple_of(align) {
            return None;
        }
        self.bytes().get(start as usize..end as usize)
    }

    fn u32_at(&self, data: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            data.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    }
}

/// A hash table inside a file. Lookups follow the bloom filter and bucket
/// chains; out-of-range pointers read as missing, never panic.
#[derive(Clone, Copy)]
pub struct Table<'a> {
    file: &'a GvdbFile,
    start: u32,
    end: u32,
}

/// The parsed header of a table.
struct Header<'a> {
    data: &'a [u8],
    n_bloom: usize,
    shift: u32,
    n_buckets: usize,
    items_at: usize,
    n_items: usize,
}

#[derive(Clone, Copy)]
struct ItemRef {
    hash: u32,
    parent: u32,
    key_start: u32,
    key_size: u16,
    kind: u8,
    value: (u32, u32),
}

impl<'a> Table<'a> {
    fn header(&self) -> Option<Header<'a>> {
        let f = self.file;
        let data = f.region(self.start, self.end, 4)?;
        let raw = f.u32_at(data, 0)?;
        let n_bloom = (raw & ((1 << 27) - 1)) as usize;
        let shift = raw >> 27;
        let n_buckets = f.u32_at(data, 4)? as usize;
        let items_at = TABLE_HEADER_SIZE
            .checked_add(n_bloom.checked_mul(4)?)?
            .checked_add(n_buckets.checked_mul(4)?)?;
        if items_at > data.len() {
            return None;
        }
        let n_items = (data.len() - items_at) / ITEM_SIZE;
        Some(Header {
            data,
            n_bloom,
            shift,
            n_buckets,
            items_at,
            n_items,
        })
    }

    fn item(&self, h: &Header<'a>, index: usize) -> Option<ItemRef> {
        if index >= h.n_items {
            return None;
        }
        let at = h.items_at + index * ITEM_SIZE;
        let d = h.data.get(at..at + ITEM_SIZE)?;
        let f = self.file;
        let key_size = u16::from_le_bytes([d[12], d[13]]);
        Some(ItemRef {
            hash: f.u32_at(d, 0)?,
            parent: f.u32_at(d, 4)?,
            key_start: f.u32_at(d, 8)?,
            key_size,
            kind: d[14],
            value: (f.u32_at(d, 16)?, f.u32_at(d, 20)?),
        })
    }

    fn key_fragment(&self, item: &ItemRef) -> Option<&'a [u8]> {
        let start = item.key_start;
        let end = start.checked_add(u32::from(item.key_size))?;
        self.file.region(start, end, 1)
    }

    /// Whether `item`'s full key (through its parents) is `key`.
    fn check_name(&self, h: &Header<'a>, item: &ItemRef, key: &[u8]) -> bool {
        let mut remaining = key.len();
        let mut current = *item;
        // A chain longer than the table has a cycle.
        for _ in 0..=h.n_items {
            let Some(frag) = self.key_fragment(&current) else {
                return false;
            };
            if frag.len() > remaining || key[remaining - frag.len()..remaining] != *frag {
                return false;
            }
            remaining -= frag.len();
            if current.parent == NO_PARENT {
                return remaining == 0;
            }
            match self.item(h, current.parent as usize) {
                Some(p) => current = p,
                None => return false,
            }
        }
        false
    }

    /// The full key of an item, `None` for a broken parent chain.
    fn full_name(&self, h: &Header<'a>, item: &ItemRef) -> Option<Vec<u8>> {
        let mut parts = Vec::new();
        let mut current = *item;
        for _ in 0..=h.n_items {
            parts.push(self.key_fragment(&current)?);
            if current.parent == NO_PARENT {
                let mut name = Vec::new();
                for p in parts.iter().rev() {
                    name.extend_from_slice(p);
                }
                return Some(name);
            }
            current = self.item(h, current.parent as usize)?;
        }
        None
    }

    fn bloom_may_contain(&self, h: &Header<'a>, hash_value: u32) -> bool {
        if h.n_bloom == 0 {
            return true;
        }
        let word = (hash_value / 32) as usize % h.n_bloom;
        let mut mask = 1u32 << (hash_value & 31);
        mask |= 1u32 << (hash_value.checked_shr(h.shift).unwrap_or(0) & 31);
        match self.file.u32_at(h.data, TABLE_HEADER_SIZE + word * 4) {
            Some(bits) => bits & mask == mask,
            None => false,
        }
    }

    /// The item named `key`, of type `kind` if given.
    fn lookup(&self, key: &str, kind: Option<u8>) -> Option<ItemRef> {
        let h = self.header()?;
        if h.n_buckets == 0 || h.n_items == 0 {
            return None;
        }
        let key = key.as_bytes();
        let hash_value = hash(key);
        if !self.bloom_may_contain(&h, hash_value) {
            return None;
        }
        let buckets_at = TABLE_HEADER_SIZE + h.n_bloom * 4;
        let bucket = hash_value as usize % h.n_buckets;
        let mut itemno = self.file.u32_at(h.data, buckets_at + bucket * 4)? as usize;
        let lastno = if bucket == h.n_buckets - 1 {
            h.n_items
        } else {
            (self.file.u32_at(h.data, buckets_at + (bucket + 1) * 4)? as usize).min(h.n_items)
        };
        while itemno < lastno {
            let item = self.item(&h, itemno)?;
            if item.hash == hash_value
                && self.check_name(&h, &item, key)
                && kind.is_none_or(|k| k == item.kind)
            {
                return Some(item);
            }
            itemno += 1;
        }
        None
    }

    /// Every key in the table (full names), in file order.
    pub fn names(&self) -> Vec<String> {
        let Some(h) = self.header() else {
            return Vec::new();
        };
        (0..h.n_items)
            .filter_map(|i| {
                let item = self.item(&h, i)?;
                String::from_utf8(self.full_name(&h, &item)?).ok()
            })
            .collect()
    }

    /// The children of a list item (`gvdb_table_list`): for dconf, the
    /// names directly under a directory key (`"/org/"` → `["gnome/", ...]`).
    pub fn list(&self, key: &str) -> Option<Vec<String>> {
        let item = self.lookup(key, Some(b'L'))?;
        let h = self.header()?;
        let data = self.file.region(item.value.0, item.value.1, 4)?;
        if !data.len().is_multiple_of(4) {
            return None;
        }
        let mut out = Vec::with_capacity(data.len() / 4);
        for i in 0..data.len() / 4 {
            let index = self.file.u32_at(data, i * 4)? as usize;
            if let Some(child) = self.item(&h, index)
                && let Some(frag) = self.key_fragment(&child)
                && let Ok(s) = std::str::from_utf8(frag)
            {
                out.push(s.to_owned());
            }
        }
        Some(out)
    }

    /// Whether the key exists (any item type).
    pub fn has(&self, key: &str) -> bool {
        self.lookup(key, None).is_some()
    }

    /// A value item.
    pub fn value(&self, key: &str) -> Option<ValueRef<'a>> {
        let item = self.lookup(key, Some(b'v'))?;
        let data = self.file.region(item.value.0, item.value.1, 8)?;
        Some(ValueRef {
            data,
            byteswapped: self.file.swapped,
        })
    }

    /// A nested hash table item (`gschemas.compiled` keeps one per schema).
    pub fn table(&self, key: &str) -> Option<Table<'a>> {
        let item = self.lookup(key, Some(b'H'))?;
        self.file.region(item.value.0, item.value.1, 4)?;
        Some(Table {
            file: self.file,
            start: item.value.0,
            end: item.value.1,
        })
    }
}

/// A value: the GVariant serialised with type `v` (content, a zero byte,
/// the content's type string).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ValueRef<'a> {
    /// The serialised `v`.
    pub data: &'a [u8],
    /// Whether the file is in the other byte order.
    pub byteswapped: bool,
}

impl<'a> ValueRef<'a> {
    /// Splits the `v` into the content's type string and its bytes.
    pub fn split_variant(&self) -> Option<(&'a str, &'a [u8])> {
        let zero = self.data.iter().rposition(|&b| b == 0)?;
        let ty = std::str::from_utf8(&self.data[zero + 1..]).ok()?;
        if ty.is_empty() || !ty.bytes().all(|c| c.is_ascii_graphic()) {
            return None;
        }
        Some((ty, &self.data[..zero]))
    }
}

/// An item to write.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Item {
    /// A value: a GVariant serialised with type `v`, in the byte order the
    /// file will have.
    Value(Vec<u8>),
    /// A nested hash table.
    Table(TableBuilder),
    /// A list item whose children are the items naming it as their parent
    /// (dconf directories).
    Directory,
}

/// A hash table to write. Keys are kept sorted; the layout is stable (the
/// same content always gives the same bytes).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TableBuilder {
    items: BTreeMap<String, (Item, Option<String>)>,
}

impl TableBuilder {
    /// An empty table.
    pub fn new() -> TableBuilder {
        TableBuilder::default()
    }

    /// Inserts or replaces an item with an optional parent key.
    ///
    /// The parent must be another key of this table and a prefix of `key`;
    /// otherwise the item is written without a parent (its full key stored).
    pub fn insert(&mut self, key: &str, item: Item, parent: Option<&str>) {
        self.items
            .insert(key.to_owned(), (item, parent.map(str::to_owned)));
    }

    /// Inserts a value under a dconf path (`/a/b/key`), creating the
    /// directory items `/`, `/a/`, `/a/b/` with parent links as dconf does.
    pub fn insert_path(&mut self, key: &str, value: Vec<u8>) {
        let mut parent: Option<String> = None;
        for (i, _) in key.match_indices('/') {
            let dir = &key[..=i];
            if dir.len() == key.len() {
                break;
            }
            if !self.items.contains_key(dir) {
                self.items
                    .insert(dir.to_owned(), (Item::Directory, parent.clone()));
            }
            parent = Some(dir.to_owned());
        }
        self.items
            .insert(key.to_owned(), (Item::Value(value), parent));
    }

    /// Whether a key exists.
    pub fn contains(&self, key: &str) -> bool {
        self.items.contains_key(key)
    }

    /// Number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// The buffer of a file being written.
struct Writer {
    buf: Vec<u8>,
    swap: bool,
}

impl Writer {
    /// Appends `size` zero bytes at the next multiple of `align`; returns
    /// their offset.
    fn alloc(&mut self, align: usize, size: usize) -> usize {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
        let at = self.buf.len();
        self.buf.resize(at + size, 0);
        at
    }

    fn put_u32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u16(&mut self, at: usize, v: u16) {
        self.buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn offset(at: usize) -> u32 {
        u32::try_from(at).expect("hypertk-gvdb: a GVDB file is limited to 4 GiB")
    }

    fn put_bytes(&mut self, align: usize, bytes: &[u8]) -> (u32, u32) {
        let at = self.alloc(align, bytes.len());
        self.buf[at..at + bytes.len()].copy_from_slice(bytes);
        (Writer::offset(at), Writer::offset(at + bytes.len()))
    }

    /// Writes a table and everything it points to; returns its pointer.
    fn table<'t>(&mut self, table: &'t TableBuilder) -> (u32, u32) {
        struct Entry<'t> {
            key: &'t str,
            item: &'t Item,
            parent: Option<&'t str>,
            hash: u32,
        }
        // A parent must be another key of the table that prefixes the key
        // (and is short enough to be kept whatever its own parent);
        // otherwise the full key is stored. Keys whose stored part does not
        // fit the 16-bit size field are left out.
        let max = usize::from(u16::MAX);
        let fits = |key: &str, parent: Option<&str>| key.len() - parent.map_or(0, str::len) <= max;
        let valid_parent = |key: &str, parent: Option<&'t str>| {
            parent.filter(|p| {
                *p != key && key.starts_with(p) && p.len() <= max && table.items.contains_key(*p)
            })
        };
        let mut entries: Vec<Entry<'_>> = table
            .items
            .iter()
            .map(|(key, (item, parent))| Entry {
                key,
                item,
                parent: valid_parent(key, parent.as_deref()),
                hash: hash(key.as_bytes()),
            })
            .filter(|e| fits(e.key, e.parent))
            .collect();
        let n_buckets = entries.len().max(1);
        // Items are grouped by bucket; within a bucket they stay sorted.
        entries.sort_by_key(|e| (e.hash as usize % n_buckets, e.key));
        let index: HashMap<&str, u32> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key, i as u32))
            .collect();

        let size = TABLE_HEADER_SIZE + n_buckets * 4 + entries.len() * ITEM_SIZE;
        let start = self.alloc(4, size);
        self.put_u32(start, BLOOM_SHIFT << 27);
        self.put_u32(start + 4, n_buckets as u32);
        let buckets_at = start + TABLE_HEADER_SIZE;
        let mut next = 0usize;
        for b in 0..n_buckets {
            while next < entries.len() && (entries[next].hash as usize % n_buckets) < b {
                next += 1;
            }
            self.put_u32(buckets_at + b * 4, next as u32);
        }
        let items_at = buckets_at + n_buckets * 4;
        for (i, e) in entries.iter().enumerate() {
            let fragment = &e.key[e.parent.map_or(0, str::len)..];
            let (key_start, _) = self.put_bytes(1, fragment.as_bytes());
            let (kind, value) = match e.item {
                Item::Value(bytes) => (b'v', self.put_bytes(8, bytes)),
                Item::Table(t) => (b'H', self.table(t)),
                Item::Directory => {
                    let children: Vec<u8> = entries
                        .iter()
                        .filter(|c| c.parent == Some(e.key))
                        .flat_map(|c| index[c.key].to_le_bytes())
                        .collect();
                    (b'L', self.put_bytes(4, &children))
                }
            };
            let at = items_at + i * ITEM_SIZE;
            self.put_u32(at, e.hash);
            self.put_u32(at + 4, e.parent.map_or(NO_PARENT, |p| index[p]));
            self.put_u32(at + 8, key_start);
            self.put_u16(at + 12, fragment.len() as u16);
            self.buf[at + 14] = kind;
            self.buf[at + 15] = 0;
            self.put_u32(at + 16, value.0);
            self.put_u32(at + 20, value.1);
        }
        (Writer::offset(start), Writer::offset(start + size))
    }
}

/// Serialises a file with `root` as its root table; `byteswap` writes the
/// other byte order (the signature that marks the values as swapped; the
/// values themselves come serialised in that order).
///
/// # Panics
///
/// When the file would exceed 4 GiB, which GVDB's 32-bit pointers cannot
/// address. Keys whose stored part exceeds 65535 bytes are left out.
pub fn to_bytes(root: &TableBuilder, byteswap: bool) -> Vec<u8> {
    let mut w = Writer {
        buf: Vec::new(),
        swap: byteswap,
    };
    w.alloc(1, HEADER_SIZE);
    // The signature words are native integers (swapped for the other byte
    // order): they say in which byte order the values are.
    for (i, word) in SIGNATURE.into_iter().enumerate() {
        let word = if w.swap { word.swap_bytes() } else { word };
        w.buf[i * 4..i * 4 + 4].copy_from_slice(&word.to_ne_bytes());
    }
    // Version 0 and options 0 are already zero.
    let (start, end) = w.table(root);
    w.put_u32(16, start);
    w.put_u32(20, end);
    w.buf
}

/// Writes a file atomically: a temporary file in the same directory,
/// `fsync`, rename over `path`.
pub fn write_file(path: &Path, root: &TableBuilder, byteswap: bool) -> io::Result<()> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);

    let bytes = to_bytes(root, byteswap);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = dir.join(tmp_name);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    // Make the rename itself durable; a directory that cannot be opened
    // for this (unusual permissions) does not undo the write.
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_signed_djb2() {
        assert_eq!(hash(b""), 5381);
        assert_eq!(hash(b"a"), 5381 * 33 + 97);
        // Bytes above 0x7f count as negative.
        assert_eq!(hash(&[0xff]), (5381u32 * 33).wrapping_sub(1));
    }
}
