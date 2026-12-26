//! HyperTK, no upstream counterpart: icon theme lookups on a fixture tree
//! built under `CARGO_TARGET_TMPDIR`, with expected files chosen by hand
//! from the Icon Theme Specification's pseudo-code, plus a smoke test
//! against the system's themes that never fails on machine differences.

mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::{run_until, temp_dir, write};
use hypertk_core::{EventLoop, XdgDirs};
use hypertk_image::{IconSearchPath, IconTheme, decode_path};

/// The fixture: two base directories (`home` stands for `$HOME/.icons`,
/// `data` for a `$XDG_DATA_DIRS/icons`) and a `pixmaps` fallback.
struct Tree {
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
    pixmaps: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Tree {
        let root = temp_dir(tag);
        let tree = Tree {
            home: root.join("home-icons"),
            data: root.join("data/icons"),
            pixmaps: root.join("pixmaps"),
            root,
        };
        tree.build();
        tree
    }

    fn search_path(&self) -> IconSearchPath {
        IconSearchPath {
            base_dirs: vec![self.home.clone(), self.data.clone()],
            fallback_dirs: vec![self.pixmaps.clone()],
        }
    }

    fn theme(&self, name: &str) -> IconTheme {
        IconTheme::with_search_path(name, self.search_path())
    }

    fn touch(&self, path: &Path) {
        write(path, b"");
    }

    fn build(&self) {
        let (home, data) = (&self.home, &self.data);
        write(
            &home.join("Child/index.theme"),
            b"[Icon Theme]\nName=Child\nInherits=Parent,Missing\n\
              Directories=48x48/apps,scalable/apps\nScaledDirectories=24x24@2/apps\n\n\
              [48x48/apps]\nSize=48\nType=Fixed\n\n\
              [scalable/apps]\nSize=64\nType=Scalable\nMinSize=16\nMaxSize=256\n\n\
              [24x24@2/apps]\nSize=24\nScale=2\nType=Fixed\n",
        );
        // Child's directory in the second base has icons but no index.
        write(
            &data.join("Parent/index.theme"),
            b"[Icon Theme]\nName=Parent\nInherits=Child,Grand\n\
              Directories=16x16/apps,32x32/apps\n\n\
              [16x16/apps]\nSize=16\n\n\
              [32x32/apps]\nSize=32\nType=Threshold\nThreshold=4\n",
        );
        write(
            &data.join("Grand/index.theme"),
            b"[Icon Theme]\nName=Grand\nDirectories=apps\n[apps]\nSize=22\n",
        );
        write(
            &data.join("hicolor/index.theme"),
            b"[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps,scalable/apps\n\
              [48x48/apps]\nSize=48\nType=Threshold\n\
              [scalable/apps]\nSize=48\nType=Scalable\nMinSize=1\nMaxSize=512\n",
        );
        std::fs::create_dir_all(home.join("NoIndex/48x48/apps")).unwrap();

        for file in [
            "home-icons/Child/48x48/apps/exact48.png",
            "home-icons/Child/48x48/apps/both.svg",
            "home-icons/Child/48x48/apps/both.png",
            "home-icons/Child/48x48/apps/vectorfirst.xpm",
            "home-icons/Child/48x48/apps/vectorfirst.svg",
            "home-icons/Child/48x48/apps/basepref.png",
            "data/icons/Child/48x48/apps/basepref.png",
            "data/icons/Child/48x48/apps/dirorder.png",
            "home-icons/Child/scalable/apps/dirorder.svg",
            "home-icons/Child/scalable/apps/vector.svg",
            "home-icons/Child/24x24@2/apps/hidpi.png",
            "home-icons/Child/48x48/apps/hidpi.png",
            "home-icons/Child/48x48/apps/childwins.png",
            "data/icons/Parent/16x16/apps/childwins.png",
            "data/icons/Parent/16x16/apps/near.png",
            "data/icons/Parent/32x32/apps/near.png",
            "data/icons/Grand/apps/inherited.png",
            "data/icons/Parent/16x16/apps/inparent.png",
            "data/icons/hicolor/48x48/apps/inparent.png",
            "data/icons/hicolor/48x48/apps/hionly.png",
            "data/icons/hicolor/scalable/apps/hionly.svg",
            "home-icons/NoIndex/48x48/apps/orphan.png",
            "home-icons/fallback.png",
            "data/icons/fbboth.png",
            "pixmaps/fbboth.png",
            "pixmaps/pixonly.xpm",
        ] {
            self.touch(&self.root.join(file));
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn chain_and_name() {
    let tree = Tree::new("chain");
    // Child, its Inherits depth first (Parent, whose Inherits are Child,
    // seen, and Grand), Missing skipped, hicolor last.
    assert_eq!(
        tree.theme("Child").chain(),
        ["Child", "Parent", "Grand", "hicolor"]
    );
    assert_eq!(
        tree.theme("Parent").chain(),
        ["Parent", "Child", "Grand", "hicolor"]
    );
    assert_eq!(tree.theme("Grand").chain(), ["Grand", "hicolor"]);
    assert_eq!(tree.theme("hicolor").chain(), ["hicolor"]);
    // A directory without index.theme is not a theme.
    let missing = tree.theme("NoIndex");
    assert_eq!(missing.name(), "hicolor");
    assert_eq!(missing.chain(), ["hicolor"]);
    assert_eq!(tree.theme("Child").name(), "Child");
    assert_eq!(tree.theme("Child").search_path(), tree.search_path());
}

#[test]
fn lookup_follows_the_specification() {
    let tree = Tree::new("lookup");
    let theme = tree.theme("Child");
    let found = |icon: &str, size: u32, scale: u32| theme.lookup(icon, size, scale);
    let at = |relative: &str| Some(tree.path(relative));

    // An exact Fixed directory.
    assert_eq!(
        found("exact48", 48, 1),
        at("home-icons/Child/48x48/apps/exact48.png")
    );
    // Extensions in the order png, svg, xpm.
    assert_eq!(
        found("both", 48, 1),
        at("home-icons/Child/48x48/apps/both.png")
    );
    assert_eq!(
        found("vectorfirst", 48, 1),
        at("home-icons/Child/48x48/apps/vectorfirst.svg")
    );
    // Base directories in order within one icon directory.
    assert_eq!(
        found("basepref", 48, 1),
        at("home-icons/Child/48x48/apps/basepref.png")
    );
    // Icon directories come before base directories: 48x48/apps (only in
    // the second base) is listed before scalable/apps (first base).
    assert_eq!(
        found("dirorder", 48, 1),
        at("data/icons/Child/48x48/apps/dirorder.png")
    );
    // Scalable: MinSize 16 to MaxSize 256.
    assert_eq!(
        found("vector", 100, 1),
        at("home-icons/Child/scalable/apps/vector.svg")
    );
    // Scale: the @2 directory matches size 24 at scale 2 only.
    assert_eq!(
        found("hidpi", 24, 2),
        at("home-icons/Child/24x24@2/apps/hidpi.png")
    );
    assert_eq!(
        found("hidpi", 48, 1),
        at("home-icons/Child/48x48/apps/hidpi.png")
    );
    // The first theme with any match wins, even at a worse size.
    assert_eq!(
        found("childwins", 16, 1),
        at("home-icons/Child/48x48/apps/childwins.png")
    );
    // Inherited themes and hicolor.
    assert_eq!(
        found("inherited", 22, 1),
        at("data/icons/Grand/apps/inherited.png")
    );
    assert_eq!(
        found("inparent", 48, 1),
        at("data/icons/Parent/16x16/apps/inparent.png")
    );
    assert_eq!(
        found("hionly", 48, 1),
        at("data/icons/hicolor/48x48/apps/hionly.png")
    );
    // hicolor 48x48 is Threshold 46..=50: 128 falls to scalable.
    assert_eq!(
        found("hionly", 128, 1),
        at("data/icons/hicolor/scalable/apps/hionly.svg")
    );
    // Fallbacks: base directories first, then pixmaps.
    assert_eq!(found("fallback", 48, 1), at("home-icons/fallback.png"));
    assert_eq!(found("fbboth", 48, 1), at("data/icons/fbboth.png"));
    assert_eq!(found("pixonly", 48, 1), at("pixmaps/pixonly.xpm"));
    // Icons of a theme without index.theme are never found.
    assert_eq!(found("orphan", 48, 1), None);
    assert_eq!(found("nothing-at-all", 48, 1), None);
    // An extension given by a desktop entry is ignored.
    assert_eq!(
        found("exact48.png", 48, 1),
        at("home-icons/Child/48x48/apps/exact48.png")
    );
    assert_eq!(
        found("exact48.svg", 48, 1),
        at("home-icons/Child/48x48/apps/exact48.png")
    );
}

#[test]
fn closest_size_when_nothing_matches() {
    let tree = Tree::new("closest");
    let theme = tree.theme("Parent");
    let at = |relative: &str| Some(tree.path(relative));
    // Size 24: 16x16 (Threshold 2) is 24 - 16 = 8 away, 32x32 (Threshold 4)
    // is 32 - 24 = 8 away; a tie keeps the first directory.
    assert_eq!(
        theme.lookup("near", 24, 1),
        at("data/icons/Parent/16x16/apps/near.png")
    );
    // Size 25: 9 against 7.
    assert_eq!(
        theme.lookup("near", 25, 1),
        at("data/icons/Parent/32x32/apps/near.png")
    );
    // Size 29 is within 32 +- 4: a match in the first pass.
    assert_eq!(
        theme.lookup("near", 29, 1),
        at("data/icons/Parent/32x32/apps/near.png")
    );
    // Size 18 is within 16 +- 2.
    assert_eq!(
        theme.lookup("near", 18, 1),
        at("data/icons/Parent/16x16/apps/near.png")
    );
}

#[test]
fn absolute_paths_and_fallback_names() {
    let tree = Tree::new("absolute");
    let theme = tree.theme("Child");
    let file = tree.path("pixmaps/pixonly.xpm");
    assert_eq!(
        theme.lookup(file.to_str().unwrap(), 48, 1),
        Some(file.clone())
    );
    assert_eq!(theme.lookup(tree.pixmaps.to_str().unwrap(), 48, 1), None);
    let missing = tree.path("pixmaps/none.png");
    assert_eq!(theme.lookup(missing.to_str().unwrap(), 48, 1), None);
    assert_eq!(
        theme.lookup_with_fallbacks("exact48-symbolic-extra", 48, 1),
        Some(tree.path("home-icons/Child/48x48/apps/exact48.png"))
    );
    assert_eq!(theme.lookup_with_fallbacks("absent-name", 48, 1), None);
    assert_eq!(
        theme.lookup_first(&["absent", "hionly", "exact48"], 48, 1),
        Some(tree.path("data/icons/hicolor/48x48/apps/hionly.png"))
    );
}

#[test]
fn listings_are_cached_until_invalidated() {
    let tree = Tree::new("invalidate");
    let theme = tree.theme("Child");
    assert_eq!(theme.lookup("late", 48, 1), None);
    let late = tree.path("home-icons/Child/48x48/apps/late.png");
    tree.touch(&late);
    // The cached listing does not have it yet.
    assert_eq!(theme.lookup("late", 48, 1), None);
    theme.invalidate();
    assert_eq!(theme.lookup("late", 48, 1), Some(late));
}

#[test]
fn watch_sees_new_icons() {
    let tree = Tree::new("watch");
    let theme = tree.theme("Child");
    let event_loop = EventLoop::new().unwrap();
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    let watch = theme
        .watch(&event_loop, move || counter.set(counter.get() + 1))
        .unwrap();
    assert_eq!(theme.lookup("fresh", 48, 1), None);
    let fresh = tree.path("home-icons/Child/48x48/apps/fresh.png");
    tree.touch(&fresh);
    run_until(&event_loop, || changes.get() > 0);
    assert_eq!(theme.lookup("fresh", 48, 1), Some(fresh));

    // An icon directory listed in index.theme appears in the second base
    // directory (moved in whole): found, and watched after re-arming.
    let count = changes.get();
    tree.touch(&tree.path("staging/scalable/apps/newer.svg"));
    std::fs::rename(
        tree.path("staging/scalable"),
        tree.path("data/icons/Child/scalable"),
    )
    .unwrap();
    run_until(&event_loop, || changes.get() > count);
    // The first base's scalable/apps has no `newer`; the second's has.
    assert_eq!(
        theme.lookup("newer", 100, 1),
        Some(tree.path("data/icons/Child/scalable/apps/newer.svg"))
    );
    let count = changes.get();
    let newest = tree.path("data/icons/Child/scalable/apps/newest.svg");
    tree.touch(&newest);
    run_until(&event_loop, || changes.get() > count);
    assert_eq!(theme.lookup("newest", 100, 1), Some(newest));

    // After the watch is dropped nothing runs.
    drop(watch);
    let count = changes.get();
    tree.touch(&tree.path("home-icons/Child/48x48/apps/unseen.png"));
    common::run_for(&event_loop, std::time::Duration::from_millis(100));
    assert_eq!(changes.get(), count);
}

#[test]
fn search_path_from_xdg() {
    let xdg = XdgDirs {
        home: Some(PathBuf::from("/h")),
        data_home: Some(PathBuf::from("/h/data")),
        data_dirs: vec![PathBuf::from("/a"), PathBuf::from("/b")],
        ..XdgDirs::default()
    };
    let path = IconSearchPath::from_xdg(&xdg);
    assert_eq!(
        path.base_dirs,
        [
            PathBuf::from("/h/.icons"),
            PathBuf::from("/h/data/icons"),
            PathBuf::from("/a/icons"),
            PathBuf::from("/b/icons")
        ]
    );
    assert_eq!(path.fallback_dirs, [PathBuf::from("/usr/share/pixmaps")]);
    let bare = IconSearchPath::from_xdg(&XdgDirs::default());
    assert!(bare.base_dirs.is_empty());
}

/// The system's themes, without the user's directories: whatever is
/// installed, a found file exists and decoding it does not panic.
#[test]
fn smoke_against_system_themes() {
    let xdg = XdgDirs::from_lookup(|key| match key {
        "XDG_DATA_DIRS" => Some("/usr/local/share:/usr/share".into()),
        _ => None,
    });
    for theme_name in ["hicolor", "Adwaita", "breeze"] {
        let theme = IconTheme::from_name_in(theme_name, &xdg);
        let chain = theme.chain();
        if theme.name() != "hicolor" {
            assert_eq!(chain.first().map(String::as_str), Some(theme_name));
        }
        for icon in [
            "folder",
            "text-x-generic",
            "application-x-executable",
            "edit-copy",
        ] {
            if let Some(path) = theme.lookup_with_fallbacks(icon, 48, 1) {
                assert!(path.exists(), "{}", path.display());
                let result = decode_path(&path, Some((48, 48)), 1);
                eprintln!(
                    "{theme_name}/{icon}: {} -> {:?}",
                    path.display(),
                    result.map(|p| (p.width, p.height))
                );
            }
        }
    }
}
