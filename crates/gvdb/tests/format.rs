// HyperTK, no upstream counterpart.
//
// The GVDB format through our own writer and reader: lookups, lists, nested
// tables, both byte orders, the exact bytes of a small file, and corrupt
// input.

use hypertk_gvariant::{ByteOrder, Variant, VariantType};
use hypertk_gvdb::{GvdbFile, Item, TableBuilder, to_bytes, write_file};
use std::path::PathBuf;

/// A value item: `v` serialised in the file's byte order.
fn value(v: Variant, byteswap: bool) -> Vec<u8> {
    let order = match (ByteOrder::NATIVE, byteswap) {
        (o, false) => o,
        (ByteOrder::Little, true) => ByteOrder::Big,
        (ByteOrder::Big, true) => ByteOrder::Little,
    };
    Variant::Variant(Box::new(v)).to_bytes(order)
}

fn decode(file: &GvdbFile, data: hypertk_gvdb::ValueRef<'_>) -> Variant {
    let order = match (ByteOrder::NATIVE, file.byteswapped()) {
        (o, false) => o,
        (ByteOrder::Little, true) => ByteOrder::Big,
        (ByteOrder::Big, true) => ByteOrder::Little,
    };
    let (ty, bytes) = data.split_variant().expect("a v value");
    Variant::from_bytes(&VariantType::new(ty).unwrap(), bytes, order)
}

fn sample(byteswap: bool) -> TableBuilder {
    let mut root = TableBuilder::new();
    root.insert_path("/org/example/flag", value(Variant::Boolean(true), byteswap));
    root.insert_path("/org/example/count", value(Variant::Uint32(7), byteswap));
    root.insert_path(
        "/org/example/deep/name",
        value(Variant::String("x".into()), byteswap),
    );
    root.insert_path("/top", value(Variant::Double(0.5), byteswap));
    let mut nested = TableBuilder::new();
    nested.insert("a", Item::Value(value(Variant::Int64(-1), byteswap)), None);
    nested.insert(
        "b",
        Item::Value(value(Variant::string_array(&["p", "q"]), byteswap)),
        None,
    );
    root.insert(".locks", Item::Table(nested), None);
    root
}

#[test]
fn write_and_read_both_byte_orders() {
    for byteswap in [false, true] {
        let bytes = to_bytes(&sample(byteswap), byteswap);
        let file = GvdbFile::from_bytes(bytes.clone()).unwrap();
        assert_eq!(file.byteswapped(), byteswap);
        assert_eq!(file.bytes(), &bytes[..]);
        let root = file.root();
        let mut names = root.names();
        names.sort();
        assert_eq!(
            names,
            [
                ".locks",
                "/",
                "/org/",
                "/org/example/",
                "/org/example/count",
                "/org/example/deep/",
                "/org/example/deep/name",
                "/org/example/flag",
                "/top",
            ]
        );
        let get = |k: &str| decode(&file, root.value(k).unwrap());
        assert_eq!(get("/org/example/flag"), Variant::Boolean(true));
        assert_eq!(get("/org/example/count"), Variant::Uint32(7));
        assert_eq!(get("/org/example/deep/name"), Variant::String("x".into()));
        assert_eq!(get("/top"), Variant::Double(0.5));
        let mut top = root.list("/").unwrap();
        top.sort();
        assert_eq!(top, ["org/", "top"]);
        let mut ex = root.list("/org/example/").unwrap();
        ex.sort();
        assert_eq!(ex, ["count", "deep/", "flag"]);
        assert_eq!(root.list("/org/example/flag"), None);
        assert!(root.has("/org/"));
        assert!(root.has(".locks"));
        assert!(!root.has("/org"));
        assert!(!root.has("/missing"));
        assert!(root.value("/org/").is_none());
        assert!(root.table("/org/example/flag").is_none());
        let locks = root.table(".locks").unwrap();
        assert_eq!(decode(&file, locks.value("a").unwrap()), Variant::Int64(-1));
        assert_eq!(
            decode(&file, locks.value("b").unwrap()),
            Variant::string_array(&["p", "q"])
        );
        assert_eq!(locks.names().len(), 2);
    }
}

#[test]
fn layout_is_stable_and_exact() {
    let a = to_bytes(&sample(false), false);
    let b = to_bytes(&sample(false), false);
    assert_eq!(a, b);

    // An empty table: header, then a table with no bloom words (shift 5,
    // as GLib's writer leaves it), one bucket and no items. Everything but
    // the signature is little endian.
    let empty = to_bytes(&TableBuilder::new(), false);
    let mut expected = b"GVariant".to_vec();
    for word in [0u32, 0, 24, 36, 5 << 27, 1, 0] {
        expected.extend_from_slice(&word.to_le_bytes());
    }
    if ByteOrder::NATIVE == ByteOrder::Big {
        // The signature words are native integers.
        expected[..8].copy_from_slice(b"raVGtnai");
    }
    assert_eq!(empty, expected);
    let swapped = to_bytes(&TableBuilder::new(), true);
    let mut swapped_sig = expected[..8].to_vec();
    swapped_sig[..4].reverse();
    swapped_sig[4..].reverse();
    assert_eq!(&swapped[..8], &swapped_sig[..]);
    assert_eq!(&swapped[8..], &expected[8..]);
    let file = GvdbFile::from_bytes(empty).unwrap();
    assert!(file.root().names().is_empty());
    assert!(!file.root().has(""));

    // One value item, byte by byte.
    let mut t = TableBuilder::new();
    t.insert("k", Item::Value(vec![1, 0, b'y']), None);
    let bytes = to_bytes(&t, false);
    let h = 5381u32.wrapping_mul(33).wrapping_add(u32::from(b'k'));
    let mut expected = b"GVariant".to_vec();
    for word in [0u32, 0, 24, 24 + 8 + 4 + 24, 5 << 27, 1, 0, h, u32::MAX, 60] {
        expected.extend_from_slice(&word.to_le_bytes());
    }
    expected.extend_from_slice(&1u16.to_le_bytes());
    expected.extend_from_slice(b"v\0");
    for word in [64u32, 67] {
        expected.extend_from_slice(&word.to_le_bytes());
    }
    expected.push(b'k');
    expected.extend_from_slice(&[0, 0, 0]);
    expected.extend_from_slice(&[1, 0, b'y']);
    if ByteOrder::NATIVE == ByteOrder::Big {
        expected[..8].copy_from_slice(b"raVGtnai");
    }
    assert_eq!(bytes, expected);
}

#[test]
fn many_keys_and_parents() {
    let mut root = TableBuilder::new();
    for i in 0..2000 {
        root.insert_path(
            &format!("/a{}/b{}/k{i}", i % 7, i % 13),
            value(Variant::Int32(i), false),
        );
    }
    let file = GvdbFile::from_bytes(to_bytes(&root, false)).unwrap();
    let r = file.root();
    for i in 0..2000 {
        let key = format!("/a{}/b{}/k{i}", i % 7, i % 13);
        assert_eq!(
            decode(&file, r.value(&key).unwrap()),
            Variant::Int32(i),
            "{key}"
        );
    }
    assert_eq!(r.list("/").unwrap().len(), 7);
    assert_eq!(r.names().len(), root.len());
    // A parent that is not a prefix, or missing, is ignored by the writer.
    let mut t = TableBuilder::new();
    t.insert("/x/", Item::Directory, None);
    t.insert(
        "/y/k",
        Item::Value(value(Variant::Byte(1), false)),
        Some("/x/"),
    );
    t.insert(
        "/z",
        Item::Value(value(Variant::Byte(2), false)),
        Some("/nope/"),
    );
    let file = GvdbFile::from_bytes(to_bytes(&t, false)).unwrap();
    assert!(file.root().has("/y/k"));
    assert!(file.root().has("/z"));
    assert_eq!(file.root().list("/x/").unwrap(), Vec::<String>::new());
}

#[test]
fn bad_headers_are_errors() {
    assert!(GvdbFile::from_bytes(Vec::new()).is_err());
    assert!(GvdbFile::from_bytes(b"GVariant".to_vec()).is_err());
    let mut bytes = to_bytes(&sample(false), false);
    bytes[0] = b'X';
    assert!(GvdbFile::from_bytes(bytes).is_err());
    let mut bytes = to_bytes(&sample(false), false);
    bytes[8] = 1;
    assert!(GvdbFile::from_bytes(bytes).is_err());
}

fn exercise(file: &GvdbFile) {
    let root = file.root();
    for name in root.names() {
        let _ = root.has(&name);
        let _ = root.list(&name);
        if let Some(v) = root.value(&name) {
            let _ = v.split_variant();
        }
        if let Some(t) = root.table(&name) {
            for n in t.names() {
                let _ = t.value(&n);
            }
        }
    }
    for key in ["/", "/org/", "/org/example/flag", ".locks", "/top", ""] {
        let _ = root.value(key);
        let _ = root.list(key);
        let _ = root.table(key).map(|t| t.names());
    }
}

#[test]
fn corrupt_files_never_panic() {
    for byteswap in [false, true] {
        let good = to_bytes(&sample(byteswap), byteswap);
        // Every truncation.
        for len in 0..good.len() {
            if let Ok(file) = GvdbFile::from_bytes(good[..len].to_vec()) {
                exercise(&file);
            }
        }
        // Every single byte set to a few hostile values.
        for i in 0..good.len() {
            for b in [0x00, 0xff, 0x7f, 0x18, 0x01] {
                let mut bad = good.clone();
                bad[i] = b;
                if let Ok(file) = GvdbFile::from_bytes(bad) {
                    exercise(&file);
                }
            }
        }
    }
    // Pseudo-random garbage behind a valid header.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..2000 {
        let mut bytes = b"GVariant".to_vec();
        bytes.extend_from_slice(&[0; 8]);
        for _ in 0..64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            bytes.push((seed >> 24) as u8 & if seed & 1 == 0 { 0x3f } else { 0xff });
        }
        bytes[16..20].copy_from_slice(&24u32.to_le_bytes());
        let len = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&len.to_le_bytes());
        if let Ok(file) = GvdbFile::from_bytes(bytes) {
            exercise(&file);
        }
    }
    // A parent cycle.
    let mut t = TableBuilder::new();
    t.insert("/a/", Item::Directory, None);
    t.insert("/a/b", Item::Value(vec![0, b'y']), Some("/a/"));
    let mut bytes = to_bytes(&t, false);
    let file = GvdbFile::from_bytes(bytes.clone()).unwrap();
    assert!(file.root().has("/a/b"));
    // Point every parent field at item 0 or 1 (their own chain loops).
    let table_start = 24 + 8 + 2 * 4;
    for i in 0..2 {
        let at = table_start + i * 24 + 4;
        bytes[at..at + 4].copy_from_slice(&((1 - i) as u32).to_le_bytes());
    }
    let file = GvdbFile::from_bytes(bytes).unwrap();
    assert!(!file.root().has("/a/b"));
    assert!(file.root().names().is_empty());
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("gvdb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn write_file_is_atomic_and_mmap_reads() {
    let dir = TempDir::new("atomic");
    let path = dir.0.join("db");
    write_file(&path, &sample(false), false).unwrap();
    let first = GvdbFile::open(&path).unwrap();
    assert_eq!(first.bytes(), &to_bytes(&sample(false), false)[..]);
    // Replacing the file keeps the old mapping intact.
    let mut other = TableBuilder::new();
    other.insert_path("/new", value(Variant::Byte(1), false));
    write_file(&path, &other, false).unwrap();
    assert!(first.root().has("/org/example/flag"));
    let second = GvdbFile::open(&path).unwrap();
    assert!(second.root().has("/new"));
    assert!(!second.root().has("/org/example/flag"));
    // No temporary file is left behind.
    let entries: Vec<_> = std::fs::read_dir(&dir.0).unwrap().collect();
    assert_eq!(entries.len(), 1);
    // A short file is an error, a missing one too.
    std::fs::write(dir.0.join("short"), b"GVar").unwrap();
    assert!(GvdbFile::open(&dir.0.join("short")).is_err());
    std::fs::write(dir.0.join("empty"), b"").unwrap();
    assert!(GvdbFile::open(&dir.0.join("empty")).is_err());
    assert!(GvdbFile::open(&dir.0.join("missing")).is_err());
    // The file is Send + Sync.
    fn assert_send_sync<T: Send + Sync>(_: &T) {}
    assert_send_sync(&second);
    let shared = std::sync::Arc::new(second);
    let t = {
        let shared = shared.clone();
        std::thread::spawn(move || shared.root().has("/new"))
    };
    assert!(t.join().unwrap());
}

#[test]
fn insert_path_creates_directories() {
    let mut t = TableBuilder::new();
    t.insert_path("/a/b/c", vec![0, b'y']);
    assert!(t.contains("/"));
    assert!(t.contains("/a/"));
    assert!(t.contains("/a/b/"));
    assert!(t.contains("/a/b/c"));
    assert_eq!(t.len(), 4);
    t.insert_path("/a/d", vec![0, b'y']);
    assert_eq!(t.len(), 5);
    assert!(!t.is_empty());
}
