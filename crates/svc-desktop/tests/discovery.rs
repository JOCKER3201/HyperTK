//! HyperTK, no upstream counterpart: discovery of desktop entries over
//! trees written under the target's temporary directory.

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use common::{desktop, dispatch_for, dispatch_until, scratch, watchdog, write};
use hypertk_core::{EventLoop, XdgDirs};
use hypertk_svc_desktop::applications::{application_dirs, current_desktops};
use hypertk_svc_desktop::{
    AppCatalog, Applications, ApplicationsChange, ApplicationsOptions, Locale,
};

/// `home`, `usr1` and `usr2` under a scratch directory, with explicit XDG
/// directories (never the real ones).
struct Tree {
    root: PathBuf,
    xdg: XdgDirs,
}

impl Tree {
    fn new(name: &str) -> Tree {
        let root = scratch(name);
        let xdg = XdgDirs {
            home: Some(root.join("home")),
            data_home: Some(root.join("home/.local/share")),
            data_dirs: vec![root.join("usr1/share"), root.join("usr2/share")],
            config_home: Some(root.join("home/.config")),
            config_dirs: vec![root.join("etc")],
            ..XdgDirs::default()
        };
        Tree { root, xdg }
    }

    /// The applications directory of the n-th data directory (0: the user's).
    fn dir(&self, rank: usize) -> PathBuf {
        application_dirs(&self.xdg)[rank].clone()
    }

    fn put(&self, rank: usize, file: &str, text: &str) {
        write(&self.dir(rank).join(file), text);
    }

    fn catalog(&self) -> AppCatalog {
        AppCatalog::scan(&application_dirs(&self.xdg), None)
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

fn ids(catalog: &AppCatalog) -> Vec<&str> {
    catalog.entries.keys().map(String::as_str).collect()
}

#[test]
fn the_directories_follow_the_xdg_order() {
    let tree = Tree::new("discovery-dirs");
    assert_eq!(
        application_dirs(&tree.xdg),
        [
            tree.root.join("home/.local/share/applications"),
            tree.root.join("usr1/share/applications"),
            tree.root.join("usr2/share/applications"),
        ]
    );
    // The specification's defaults.
    let defaults = XdgDirs::from_lookup(|key| (key == "HOME").then(|| "/srv/user".into()));
    assert_eq!(
        application_dirs(&defaults),
        [
            PathBuf::from("/srv/user/.local/share/applications"),
            PathBuf::from("/usr/local/share/applications"),
            PathBuf::from("/usr/share/applications"),
        ]
    );
}

#[test]
fn current_desktop_names() {
    assert_eq!(
        current_desktops(Some("Hyprland:GNOME")),
        ["Hyprland", "GNOME"]
    );
    assert_eq!(current_desktops(Some(":KDE::")), ["KDE"]);
    assert!(current_desktops(Some("")).is_empty());
    assert!(current_desktops(None).is_empty());
}

#[test]
fn the_most_important_directory_wins() {
    let tree = Tree::new("discovery-precedence");
    tree.put(0, "a.desktop", &desktop("A from home", "a", ""));
    tree.put(1, "a.desktop", &desktop("A from usr1", "a", ""));
    tree.put(2, "a.desktop", &desktop("A from usr2", "a", ""));
    tree.put(1, "b.desktop", &desktop("B from usr1", "b", ""));
    tree.put(2, "b.desktop", &desktop("B from usr2", "b", ""));
    tree.put(2, "c.desktop", &desktop("C from usr2", "c", ""));
    let catalog = tree.catalog();
    assert_eq!(ids(&catalog), ["a.desktop", "b.desktop", "c.desktop"]);
    assert_eq!(catalog.entries["a.desktop"].name, "A from home");
    assert_eq!(catalog.entries["b.desktop"].name, "B from usr1");
    assert_eq!(catalog.entries["c.desktop"].name, "C from usr2");
    assert_eq!(catalog.ranks["a.desktop"], 0);
    assert_eq!(catalog.ranks["b.desktop"], 1);
    assert_eq!(catalog.ranks["c.desktop"], 2);
    assert_eq!(catalog.dirs.len(), 3);
    // `get` takes the id with or without the suffix.
    assert_eq!(catalog.get("a").unwrap().name, "A from home");
    assert_eq!(catalog.get("a.desktop").unwrap().name, "A from home");
    assert!(catalog.get("zzz").is_none());
    assert_eq!(
        catalog.entries["a.desktop"].path,
        tree.dir(0).join("a.desktop")
    );
}

#[test]
fn a_hidden_entry_deletes_the_system_one() {
    let tree = Tree::new("discovery-hidden");
    tree.put(0, "gone.desktop", &desktop("Gone", "gone", "Hidden=true"));
    tree.put(1, "gone.desktop", &desktop("Gone for real", "gone", ""));
    tree.put(1, "kept.desktop", &desktop("Kept", "kept", ""));
    let catalog = tree.catalog();
    // The hidden entry stays in `entries` (it won); a launcher drops it.
    assert!(catalog.entries["gone.desktop"].hidden);
    let shown: Vec<String> = catalog
        .visible(&[], None)
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    assert_eq!(shown, ["kept.desktop"]);
}

#[test]
fn a_broken_file_hides_the_same_id_below_it() {
    let tree = Tree::new("discovery-broken");
    tree.put(0, "broken.desktop", "[Desktop Entry]\nthis is not valid\n");
    tree.put(1, "broken.desktop", &desktop("Fine", "fine", ""));
    tree.put(1, "also-fine.desktop", &desktop("Also fine", "fine", ""));
    let catalog = tree.catalog();
    assert_eq!(ids(&catalog), ["also-fine.desktop"]);
}

#[test]
fn subdirectories_make_ids_with_dashes() {
    let tree = Tree::new("discovery-subdirs");
    tree.put(1, "kde/konsole.desktop", &desktop("Konsole", "konsole", ""));
    tree.put(1, "a/b/c.desktop", &desktop("Deep", "c", ""));
    tree.put(
        2,
        "kde-konsole.desktop",
        &desktop("Shadowed", "konsole", ""),
    );
    // A collision inside one directory: a file and a directory path make the
    // same id; the earlier name in byte order (`x` before `x-y.desktop`)
    // wins, deterministically.
    tree.put(1, "x-y.desktop", &desktop("Flat", "y", ""));
    tree.put(1, "x/y.desktop", &desktop("Nested", "y", ""));
    let catalog = tree.catalog();
    assert_eq!(
        ids(&catalog),
        ["a-b-c.desktop", "kde-konsole.desktop", "x-y.desktop"]
    );
    // The more important directory has the id, whatever the path.
    assert_eq!(catalog.entries["kde-konsole.desktop"].name, "Konsole");
    assert_eq!(catalog.ranks["kde-konsole.desktop"], 1);
    assert_eq!(catalog.entries["x-y.desktop"].name, "Nested");
}

#[test]
fn only_desktop_files_and_regular_files_count() {
    let tree = Tree::new("discovery-kinds");
    tree.put(1, "real.desktop", &desktop("Real", "real", ""));
    tree.put(1, "notes.txt", &desktop("Text", "text", ""));
    tree.put(1, "noext", &desktop("No extension", "noext", ""));
    tree.put(1, "mimeinfo.cache", "[MIME Cache]\n");
    fs::create_dir_all(tree.dir(1).join("folder.desktop")).unwrap();
    symlink("nowhere.desktop", tree.dir(1).join("dangling.desktop")).unwrap();
    let catalog = tree.catalog();
    assert_eq!(ids(&catalog), ["real.desktop"]);
}

#[test]
fn links_are_followed_and_loops_end() {
    let tree = Tree::new("discovery-links");
    // A linked directory and a linked file.
    write(
        &tree.root.join("elsewhere/linked.desktop"),
        &desktop("Linked", "linked", ""),
    );
    fs::create_dir_all(tree.dir(1)).unwrap();
    symlink(tree.root.join("elsewhere"), tree.dir(1).join("dir-link")).unwrap();
    symlink(
        tree.root.join("elsewhere/linked.desktop"),
        tree.dir(1).join("file-link.desktop"),
    )
    .unwrap();
    // A loop: a directory that links to its own parent.
    symlink(tree.dir(1), tree.dir(1).join("dir-link/up")).unwrap();
    tree.put(1, "plain.desktop", &desktop("Plain", "plain", ""));
    let catalog = tree.catalog();
    assert_eq!(
        ids(&catalog),
        [
            "dir-link-linked.desktop",
            "file-link.desktop",
            "plain.desktop"
        ]
    );
}

#[test]
fn the_visible_list_filters_and_sorts() {
    let tree = Tree::new("discovery-visible");
    tree.put(1, "z.desktop", &desktop("Z", "true", ""));
    tree.put(1, "a.desktop", &desktop("A", "true", ""));
    tree.put(
        1,
        "nodisplay.desktop",
        &desktop("N", "true", "NoDisplay=true"),
    );
    tree.put(
        1,
        "only.desktop",
        &desktop("O", "true", "OnlyShowIn=GNOME;"),
    );
    tree.put(
        1,
        "not.desktop",
        &desktop("T", "true", "NotShowIn=Hyprland;"),
    );
    tree.put(
        1,
        "missing.desktop",
        &desktop("M", "true", "TryExec=no-such-program"),
    );
    tree.put(1, "found.desktop", &desktop("F", "true", "TryExec=sh"));
    let catalog = tree.catalog();
    let path_env = std::ffi::OsString::from(common::TEST_PATH);
    let shown = |desktops: &[&str]| -> Vec<String> {
        catalog
            .visible(&names(desktops), Some(&path_env))
            .iter()
            .map(|entry| entry.id.clone())
            .collect()
    };
    assert_eq!(
        shown(&["Hyprland"]),
        ["a.desktop", "found.desktop", "z.desktop"]
    );
    assert_eq!(
        shown(&["GNOME"]),
        [
            "a.desktop",
            "found.desktop",
            "not.desktop",
            "only.desktop",
            "z.desktop"
        ]
    );
}

#[test]
fn window_classes_find_entries() {
    let tree = Tree::new("discovery-classes");
    tree.put(
        1,
        "org.mozilla.firefox.desktop",
        &desktop("Firefox", "ff", ""),
    );
    tree.put(1, "foot.desktop", &desktop("Foot", "foot", ""));
    tree.put(
        1,
        "terminal.desktop",
        &desktop("Term", "t", "StartupWMClass=Alacritty"),
    );
    tree.put(1, "alacritty.desktop", &desktop("Wrong", "t", ""));
    tree.put(
        1,
        "gone.desktop",
        &desktop("Hidden", "t", "Hidden=true\nStartupWMClass=ghost"),
    );
    let catalog = tree.catalog();
    let class = |name: &str| {
        catalog
            .find_by_window_class(name)
            .map(|entry| entry.id.as_str())
    };
    // StartupWMClass first (case-insensitively), then the id, then its last part.
    assert_eq!(class("alacritty"), Some("terminal.desktop"));
    assert_eq!(class("ALACRITTY"), Some("terminal.desktop"));
    assert_eq!(class("foot"), Some("foot.desktop"));
    assert_eq!(class("Foot"), Some("foot.desktop"));
    assert_eq!(
        class("org.mozilla.firefox"),
        Some("org.mozilla.firefox.desktop")
    );
    assert_eq!(class("firefox"), Some("org.mozilla.firefox.desktop"));
    assert_eq!(class("FireFox"), Some("org.mozilla.firefox.desktop"));
    assert_eq!(class("unknown"), None);
    assert_eq!(class(""), None);
    // A hidden entry is not a match.
    assert_eq!(class("ghost"), None);
}

/// Application entries without `Exec` are scanned (no warning, no
/// failure) and found by window class: the shapes found in the wild, an
/// icon-only entry with `NoDisplay` and a D-Bus activatable one. Menus do
/// not list the `NoDisplay` one.
#[test]
fn entries_without_exec_are_found_by_window_class() {
    let tree = Tree::new("discovery-no-exec");
    tree.put(
        1,
        "org.example.Helper.desktop",
        "[Desktop Entry]\nType=Application\nName=Helper\nIcon=org.example.Helper\n\
         NoDisplay=true\nStartupWMClass=example-helper\n",
    );
    tree.put(
        1,
        "org.example.Viewer.desktop",
        "[Desktop Entry]\nType=Application\nName=Viewer\nIcon=org.example.Viewer\n\
         DBusActivatable=true\nCategories=Graphics;\n",
    );
    let catalog = tree.catalog();
    assert_eq!(
        ids(&catalog),
        ["org.example.Helper.desktop", "org.example.Viewer.desktop"]
    );
    let class = |name: &str| {
        catalog
            .find_by_window_class(name)
            .map(|entry| entry.id.as_str())
    };
    assert_eq!(class("example-helper"), Some("org.example.Helper.desktop"));
    assert_eq!(
        class("org.example.Viewer"),
        Some("org.example.Viewer.desktop")
    );
    assert_eq!(class("viewer"), Some("org.example.Viewer.desktop"));
    let helper = catalog.find_by_window_class("example-helper").unwrap();
    assert_eq!(helper.exec, None);
    assert_eq!(helper.icon.as_deref(), Some("org.example.Helper"));
    let visible: Vec<String> = catalog
        .visible(&[], None)
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    assert_eq!(visible, ["org.example.Viewer.desktop"]);
}

#[test]
fn locale_is_applied() {
    let tree = Tree::new("discovery-locale");
    tree.put(1, "a.desktop", &desktop("Hello", "a", "Name[de]=Hallo"));
    let german = Locale::parse("de_DE.UTF-8");
    let catalog = AppCatalog::scan(&application_dirs(&tree.xdg), german.as_ref());
    assert_eq!(catalog.entries["a.desktop"].name, "Hallo");
}

// The service

type Changes = Rc<RefCell<Vec<ApplicationsChange>>>;

fn service(
    event_loop: &EventLoop,
    tree: &Tree,
) -> (Applications, Changes, hypertk_svc_desktop::Subscription) {
    let applications = Applications::with_options(
        event_loop,
        ApplicationsOptions {
            xdg: tree.xdg.clone(),
            desktops: names(&["Hyprland"]),
            locale: None,
            path_env: Some(common::TEST_PATH.into()),
        },
    )
    .unwrap();
    let changes: Changes = Rc::default();
    let sink = Rc::clone(&changes);
    let subscription = applications.subscribe(move |change| sink.borrow_mut().push(change.clone()));
    (applications, changes, subscription)
}

const LIMIT: Duration = Duration::from_secs(10);

#[test]
fn the_first_scan_is_announced() {
    let tree = Tree::new("discovery-initial");
    tree.put(0, "one.desktop", &desktop("One", "one", ""));
    tree.put(1, "two.desktop", &desktop("Two", "two", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, _subscription) = service(&event_loop, &tree);
    assert!(!applications.is_ready());
    assert!(applications.catalog().entries.is_empty());
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    assert_eq!(
        *changes.borrow(),
        [ApplicationsChange {
            initial: true,
            added: names(&["one.desktop", "two.desktop"]),
            removed: Vec::new(),
            changed: Vec::new(),
        }]
    );
    assert_eq!(applications.get("one").unwrap().name, "One");
    assert_eq!(applications.get("two.desktop").unwrap().name, "Two");
    let shown: Vec<String> = applications
        .visible()
        .iter()
        .map(|e| e.id.clone())
        .collect();
    assert_eq!(shown, ["one.desktop", "two.desktop"]);
    assert_eq!(applications.options().desktops, ["Hyprland"]);
    // Nothing happens while nothing changes.
    dispatch_for(&event_loop, Duration::from_millis(500));
    assert_eq!(changes.borrow().len(), 1);
}

#[test]
fn an_added_entry_is_noticed_through_inotify() {
    let tree = Tree::new("discovery-added");
    tree.put(1, "first.desktop", &desktop("First", "first", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, _subscription) = service(&event_loop, &tree);
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    changes.borrow_mut().clear();

    // An entry is added to a watched directory.
    tree.put(1, "second.desktop", &desktop("Second", "second", ""));
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(
        changes.borrow()[0],
        ApplicationsChange {
            initial: false,
            added: names(&["second.desktop"]),
            removed: Vec::new(),
            changed: Vec::new(),
        }
    );
    assert!(applications.get("second").is_some());

    // One into a subdirectory that did not exist yet: the new directory is
    // watched after the next scan.
    changes.borrow_mut().clear();
    tree.put(1, "sub/third.desktop", &desktop("Third", "third", ""));
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].added, ["sub-third.desktop"]);
    changes.borrow_mut().clear();
    tree.put(1, "sub/fourth.desktop", &desktop("Fourth", "fourth", ""));
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].added, ["sub-fourth.desktop"]);

    // A change of the contents, then a removal.
    changes.borrow_mut().clear();
    tree.put(
        1,
        "second.desktop",
        &desktop("Second, renamed", "second", ""),
    );
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].changed, ["second.desktop"]);
    assert_eq!(applications.get("second").unwrap().name, "Second, renamed");
    changes.borrow_mut().clear();
    fs::remove_file(tree.dir(1).join("first.desktop")).unwrap();
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].removed, ["first.desktop"]);
    assert!(applications.get("first").is_none());
}

#[test]
fn a_burst_of_events_makes_one_rescan() {
    let tree = Tree::new("discovery-burst");
    tree.put(1, "base.desktop", &desktop("Base", "base", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, _subscription) = service(&event_loop, &tree);
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    changes.borrow_mut().clear();
    for number in 0..5 {
        tree.put(
            1,
            &format!("burst{number}.desktop"),
            &desktop("Burst", "burst", ""),
        );
        dispatch_for(&event_loop, Duration::from_millis(30));
    }
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    dispatch_for(&event_loop, Duration::from_millis(600));
    // The 200 ms debounce restarted with every write: one change in all.
    assert_eq!(changes.borrow().len(), 1);
    assert_eq!(changes.borrow()[0].added.len(), 5);
}

#[test]
fn a_missing_directory_is_watched_through_its_ancestor() {
    let tree = Tree::new("discovery-missing");
    // Neither `home/.local/share/applications` nor `usr2` exist; `usr1`'s
    // parent chain stops at the scratch directory.
    tree.put(1, "base.desktop", &desktop("Base", "base", ""));
    assert!(!tree.dir(0).exists());
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, _subscription) = service(&event_loop, &tree);
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    changes.borrow_mut().clear();

    // The user's directory appears, with an entry that shadows a system one
    // and one of its own, one level at a time.
    fs::create_dir_all(tree.root.join("home")).unwrap();
    dispatch_for(&event_loop, Duration::from_millis(400));
    tree.put(0, "base.desktop", &desktop("Base, the user's", "base", ""));
    tree.put(0, "mine.desktop", &desktop("Mine", "mine", ""));
    dispatch_until(&event_loop, LIMIT, || applications.get("mine").is_some());
    assert_eq!(applications.get("base").unwrap().name, "Base, the user's");
    let changes = changes.borrow();
    let added: Vec<&String> = changes.iter().flat_map(|c| &c.added).collect();
    assert!(added.iter().any(|id| *id == "mine.desktop"));
    assert!(
        changes
            .iter()
            .flat_map(|c| &c.changed)
            .any(|id| id == "base.desktop")
    );
}

#[test]
fn rescan_and_unsubscribe() {
    let tree = Tree::new("discovery-rescan");
    tree.put(1, "a.desktop", &desktop("A", "a", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, subscription) = service(&event_loop, &tree);
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    changes.borrow_mut().clear();

    // A rescan with no change reports nothing.
    applications.rescan();
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert!(changes.borrow().is_empty());

    // A dropped subscription hears nothing more; another one still does.
    let other: Changes = Rc::default();
    let sink = Rc::clone(&other);
    applications
        .subscribe(move |change| sink.borrow_mut().push(change.clone()))
        .detach();
    drop(subscription);
    tree.put(1, "b.desktop", &desktop("B", "b", ""));
    dispatch_until(&event_loop, LIMIT, || !other.borrow().is_empty());
    assert!(changes.borrow().is_empty());
    assert_eq!(other.borrow()[0].added, ["b.desktop"]);
}

#[test]
fn a_callback_may_drop_the_service() {
    let tree = Tree::new("discovery-drop");
    tree.put(1, "a.desktop", &desktop("A", "a", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let applications = Applications::with_options(
        &event_loop,
        ApplicationsOptions {
            xdg: tree.xdg.clone(),
            ..ApplicationsOptions::default()
        },
    )
    .unwrap();
    let slot = Rc::new(RefCell::new(Some(applications.clone())));
    let heard = Rc::new(RefCell::new(0));
    let (own, count) = (Rc::clone(&slot), Rc::clone(&heard));
    applications
        .subscribe(move |_| {
            *count.borrow_mut() += 1;
            own.borrow_mut().take();
        })
        .detach();
    drop(applications);
    dispatch_until(&event_loop, LIMIT, || *heard.borrow() == 1);
    assert!(slot.borrow().is_none());
    dispatch_for(&event_loop, Duration::from_millis(100));
    assert_eq!(*heard.borrow(), 1);
}

// Review regression: a watched subdirectory deleted (or moved away) and made
// again before the debounced rescan kept its old watch, which the kernel had
// dropped (or which followed the moved directory): entries added to the new
// directory were never noticed.
#[test]
fn a_directory_replaced_between_rescans_is_watched_again() {
    let tree = Tree::new("discovery-replaced");
    tree.put(1, "sub/a.desktop", &desktop("A", "a", ""));
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (applications, changes, _subscription) = service(&event_loop, &tree);
    dispatch_until(&event_loop, LIMIT, || applications.is_ready());
    let sub = tree.dir(1).join("sub");

    // Deleted and made again within the 200 ms debounce.
    changes.borrow_mut().clear();
    fs::remove_dir_all(&sub).unwrap();
    fs::create_dir(&sub).unwrap();
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].removed, ["sub-a.desktop"]);
    changes.borrow_mut().clear();
    tree.put(1, "sub/b.desktop", &desktop("B", "b", ""));
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].added, ["sub-b.desktop"]);

    // Moved out of the tree and made again.
    changes.borrow_mut().clear();
    fs::rename(&sub, tree.root.join("moved-away")).unwrap();
    fs::create_dir(&sub).unwrap();
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].removed, ["sub-b.desktop"]);
    changes.borrow_mut().clear();
    tree.put(1, "sub/c.desktop", &desktop("C", "c", ""));
    dispatch_until(&event_loop, LIMIT, || !changes.borrow().is_empty());
    assert_eq!(changes.borrow()[0].added, ["sub-c.desktop"]);
    // The moved directory is no longer watched.
    changes.borrow_mut().clear();
    write(
        &tree.root.join("moved-away/d.desktop"),
        &desktop("D", "d", ""),
    );
    dispatch_for(&event_loop, Duration::from_millis(500));
    assert!(changes.borrow().is_empty());
}
