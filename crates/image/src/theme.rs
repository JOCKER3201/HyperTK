//! HyperTK, no upstream counterpart: freedesktop icon themes, written from
//! the Icon Theme Specification 0.13 (lookup, `index.theme` keys).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, PoisonError};

use hypertk_core::{EventLoop, Registration, WatchMask, XdgDirs};

use crate::IconTheme;

/// The theme every chain ends with.
const HICOLOR: &str = "hicolor";
/// File name extensions tried, in order.
const EXTENSIONS: [&str; 3] = ["png", "svg", "xpm"];

/// Where themes and fallback icons are found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IconSearchPath {
    /// Directories holding theme directories, most important first.
    pub base_dirs: Vec<PathBuf>,
    /// Directories searched for `<name>.<ext>` after every theme
    /// (the specification's `/usr/share/pixmaps`).
    pub fallback_dirs: Vec<PathBuf>,
}

impl IconSearchPath {
    /// The specification's directories: `$HOME/.icons`,
    /// `$XDG_DATA_HOME/icons`, each `$XDG_DATA_DIRS/icons`; fallback
    /// `/usr/share/pixmaps`. Missing variables are skipped.
    pub fn from_xdg(xdg: &XdgDirs) -> IconSearchPath {
        let mut base_dirs = Vec::new();
        if let Some(home) = &xdg.home {
            base_dirs.push(home.join(".icons"));
        }
        if let Some(data_home) = &xdg.data_home {
            base_dirs.push(data_home.join("icons"));
        }
        base_dirs.extend(xdg.data_dirs.iter().map(|dir| dir.join("icons")));
        IconSearchPath {
            base_dirs,
            fallback_dirs: vec![PathBuf::from("/usr/share/pixmaps")],
        }
    }
}

/// How a directory's icons match sizes (`Type` key).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirKind {
    Fixed,
    Scalable,
    Threshold,
}

/// One icon directory of an `index.theme`.
#[derive(Clone, Debug)]
struct IconDir {
    name: String,
    size: i64,
    scale: i64,
    kind: DirKind,
    min_size: i64,
    max_size: i64,
    threshold: i64,
}

impl IconDir {
    /// The specification's `DirectoryMatchesSize`.
    fn matches(&self, size: i64, scale: i64) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            DirKind::Fixed => self.size == size,
            DirKind::Scalable => self.min_size <= size && size <= self.max_size,
            DirKind::Threshold => {
                self.size - self.threshold <= size && size <= self.size + self.threshold
            }
        }
    }

    /// The specification's `DirectorySizeDistance`, as written.
    fn distance(&self, size: i64, scale: i64) -> i64 {
        let s = size * scale;
        match self.kind {
            DirKind::Fixed => (self.size * self.scale - s).abs(),
            DirKind::Scalable => {
                if s < self.min_size * self.scale {
                    self.min_size * self.scale - s
                } else if s > self.max_size * self.scale {
                    s - self.max_size * self.scale
                } else {
                    0
                }
            }
            DirKind::Threshold => {
                if s < (self.size - self.threshold) * self.scale {
                    self.min_size * self.scale - s
                } else if s > (self.size + self.threshold) * self.scale {
                    s - self.max_size * self.scale
                } else {
                    0
                }
            }
        }
    }
}

/// The parts of an `index.theme` the lookup uses.
#[derive(Debug, Default)]
struct ThemeIndex {
    inherits: Vec<String>,
    dirs: Vec<IconDir>,
}

/// The groups of a desktop-entry style file.
fn parse_groups(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = Some(name.to_owned());
            groups.entry(name.to_owned()).or_default();
            continue;
        }
        let (Some(group), Some((key, value))) = (&current, line.split_once('=')) else {
            continue;
        };
        groups
            .entry(group.clone())
            .or_default()
            .entry(key.trim().to_owned())
            .or_insert_with(|| value.trim().to_owned());
    }
    groups
}

fn list(value: Option<&String>) -> impl Iterator<Item = &str> {
    value
        .map(String::as_str)
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

fn parse_index(text: &str) -> ThemeIndex {
    let groups = parse_groups(text);
    let Some(main) = groups.get("Icon Theme") else {
        return ThemeIndex::default();
    };
    let inherits = list(main.get("Inherits")).map(str::to_owned).collect();
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    for name in list(main.get("Directories")).chain(list(main.get("ScaledDirectories"))) {
        if !seen.insert(name) {
            continue;
        }
        let Some(group) = groups.get(name) else {
            continue;
        };
        let int = |key: &str| group.get(key).and_then(|v| v.parse::<i64>().ok());
        let Some(size) = int("Size") else {
            continue;
        };
        let kind = match group.get("Type").map(String::as_str) {
            Some("Fixed") => DirKind::Fixed,
            Some("Scalable") => DirKind::Scalable,
            _ => DirKind::Threshold,
        };
        dirs.push(IconDir {
            name: name.to_owned(),
            size,
            scale: int("Scale").unwrap_or(1),
            kind,
            min_size: int("MinSize").unwrap_or(size),
            max_size: int("MaxSize").unwrap_or(size),
            threshold: int("Threshold").unwrap_or(2),
        });
    }
    ThemeIndex { inherits, dirs }
}

#[derive(Default)]
struct Cache {
    listings: HashMap<PathBuf, Arc<HashSet<OsString>>>,
    indices: HashMap<String, Option<Arc<ThemeIndex>>>,
    chain: Option<Arc<Vec<String>>>,
}

/// The shared state of an [`IconTheme`].
pub(crate) struct ThemeInner {
    name: String,
    search_path: IconSearchPath,
    cache: Mutex<Cache>,
}

impl ThemeInner {
    pub(crate) fn new(name: &str, search_path: IconSearchPath) -> ThemeInner {
        ThemeInner {
            name: name.to_owned(),
            search_path,
            cache: Mutex::new(Cache::default()),
        }
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn search_path(&self) -> &IconSearchPath {
        &self.search_path
    }

    pub(crate) fn invalidate(&self) {
        *self.cache() = Cache::default();
    }

    /// The names in a directory, read once (a missing directory is empty).
    fn listing(&self, dir: &Path) -> Arc<HashSet<OsString>> {
        if let Some(listing) = self.cache().listings.get(dir) {
            return listing.clone();
        }
        let names: HashSet<OsString> = match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok().map(|e| e.file_name()))
                .collect(),
            Err(_) => HashSet::new(),
        };
        let names = Arc::new(names);
        self.cache()
            .listings
            .entry(dir.to_path_buf())
            .or_insert(names)
            .clone()
    }

    /// The base directories that hold a directory of that theme.
    fn theme_bases(&self, theme: &str) -> Vec<&Path> {
        self.search_path
            .base_dirs
            .iter()
            .filter(|base| self.listing(base).contains(std::ffi::OsStr::new(theme)))
            .map(PathBuf::as_path)
            .collect()
    }

    /// The parsed `index.theme` of a theme from the first base directory
    /// that has one; `None`: the theme does not exist.
    fn index(&self, theme: &str) -> Option<Arc<ThemeIndex>> {
        if let Some(index) = self.cache().indices.get(theme) {
            return index.clone();
        }
        let index = self.theme_bases(theme).into_iter().find_map(|base| {
            if !self
                .listing(&base.join(theme))
                .contains(std::ffi::OsStr::new("index.theme"))
            {
                return None;
            }
            let text = std::fs::read(base.join(theme).join("index.theme")).ok()?;
            Some(Arc::new(parse_index(&String::from_utf8_lossy(&text))))
        });
        self.cache()
            .indices
            .entry(theme.to_owned())
            .or_insert(index)
            .clone()
    }

    pub(crate) fn name(&self) -> String {
        if self.index(&self.name).is_some() {
            self.name.clone()
        } else {
            HICOLOR.to_owned()
        }
    }

    pub(crate) fn chain(&self) -> Arc<Vec<String>> {
        if let Some(chain) = &self.cache().chain {
            return chain.clone();
        }
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let start = self.name();
        self.visit(&start, &mut seen, &mut chain);
        if self.index(HICOLOR).is_some() {
            chain.push(HICOLOR.to_owned());
        }
        let chain = Arc::new(chain);
        self.cache().chain = Some(chain.clone());
        chain
    }

    fn visit(&self, theme: &str, seen: &mut HashSet<String>, chain: &mut Vec<String>) {
        if theme == HICOLOR || !seen.insert(theme.to_owned()) {
            return;
        }
        let Some(index) = self.index(theme) else {
            return;
        };
        chain.push(theme.to_owned());
        for parent in &index.inherits {
            self.visit(parent, seen, chain);
        }
    }

    /// The specification's `LookupIcon` in one theme.
    fn lookup_icon(&self, theme: &str, icon: &str, size: i64, scale: i64) -> Option<PathBuf> {
        let index = self.index(theme)?;
        let bases = self.theme_bases(theme);
        let files: Vec<OsString> = EXTENSIONS
            .iter()
            .map(|ext| OsString::from(format!("{icon}.{ext}")))
            .collect();
        let find = |dir: &IconDir| -> Option<PathBuf> {
            for base in &bases {
                let path = base.join(theme).join(&dir.name);
                let listing = self.listing(&path);
                if let Some(file) = files.iter().find(|file| listing.contains(*file)) {
                    return Some(path.join(file));
                }
            }
            None
        };
        for dir in index.dirs.iter().filter(|dir| dir.matches(size, scale)) {
            if let Some(path) = find(dir) {
                return Some(path);
            }
        }
        let mut best: Option<(i64, PathBuf)> = None;
        for dir in &index.dirs {
            let distance = dir.distance(size, scale);
            if best.as_ref().is_some_and(|(min, _)| distance >= *min) {
                continue;
            }
            if let Some(path) = find(dir) {
                best = Some((distance, path));
            }
        }
        best.map(|(_, path)| path)
    }

    /// The specification's `LookupFallbackIcon`.
    fn lookup_fallback(&self, icon: &str) -> Option<PathBuf> {
        let dirs = self
            .search_path
            .base_dirs
            .iter()
            .chain(&self.search_path.fallback_dirs);
        for dir in dirs {
            let listing = self.listing(dir);
            for ext in EXTENSIONS {
                let file = format!("{icon}.{ext}");
                if listing.contains(std::ffi::OsStr::new(&file)) {
                    return Some(dir.join(file));
                }
            }
        }
        None
    }

    pub(crate) fn lookup(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        if icon.starts_with('/') {
            let path = Path::new(icon);
            return std::fs::metadata(path)
                .is_ok_and(|m| m.is_file())
                .then(|| path.to_path_buf());
        }
        let icon = [".png", ".svg", ".xpm"]
            .iter()
            .find_map(|ext| icon.strip_suffix(ext))
            .unwrap_or(icon);
        if icon.is_empty() || icon.contains('/') {
            return None;
        }
        let (size, scale) = (i64::from(size), i64::from(scale.max(1)));
        let chain = self.chain();
        chain
            .iter()
            .find_map(|theme| self.lookup_icon(theme, icon, size, scale))
            .or_else(|| self.lookup_fallback(icon))
    }

    /// The directories a watch covers: existing base directories, theme
    /// directories of the chain and their icon directories, and fallback
    /// directories.
    fn watched_dirs(&self) -> Vec<PathBuf> {
        let is_dir = |path: &Path| std::fs::metadata(path).is_ok_and(|m| m.is_dir());
        let mut dirs: Vec<PathBuf> = self
            .search_path
            .base_dirs
            .iter()
            .filter(|dir| is_dir(dir))
            .cloned()
            .collect();
        for theme in self.chain().iter() {
            let index = self.index(theme);
            for base in &self.search_path.base_dirs {
                let theme_dir = base.join(theme);
                if !is_dir(&theme_dir) {
                    continue;
                }
                if let Some(index) = &index {
                    dirs.extend(
                        index
                            .dirs
                            .iter()
                            .map(|dir| theme_dir.join(&dir.name))
                            .filter(|dir| is_dir(dir)),
                    );
                }
                dirs.push(theme_dir);
            }
        }
        dirs.extend(
            self.search_path
                .fallback_dirs
                .iter()
                .filter(|dir| is_dir(dir))
                .cloned(),
        );
        let mut seen = HashSet::new();
        dirs.retain(|dir| seen.insert(dir.clone()));
        dirs
    }
}

/// The inotify watches of [`crate::IconTheme::watch`]; dropping it ends them.
pub struct ThemeWatch {
    state: Rc<WatchState>,
}

impl std::fmt::Debug for ThemeWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThemeWatch")
            .field("watches", &self.state.registrations.borrow().len())
            .finish()
    }
}

impl Drop for ThemeWatch {
    fn drop(&mut self) {
        let registrations = std::mem::take(&mut *self.state.registrations.borrow_mut());
        drop(registrations);
        let idle = self.state.idle.borrow_mut().take();
        drop(idle);
    }
}

struct WatchState {
    theme: IconTheme,
    event_loop: EventLoop,
    changed: Rc<RefCell<dyn FnMut()>>,
    registrations: RefCell<Vec<Registration>>,
    scheduled: Cell<bool>,
    idle: RefCell<Option<Registration>>,
}

const WATCH_MASK: WatchMask = WatchMask(
    WatchMask::CREATE.0
        | WatchMask::DELETE.0
        | WatchMask::MOVED_FROM.0
        | WatchMask::MOVED_TO.0
        | WatchMask::CLOSE_WRITE.0
        | WatchMask::DELETE_SELF.0,
);

/// Adds watches on the theme's directories; errors other than a vanished
/// directory are returned.
fn arm(state: &Rc<WatchState>) -> std::io::Result<Vec<Registration>> {
    let mut registrations = Vec::new();
    for dir in state.theme.inner.watched_dirs() {
        let weak = Rc::downgrade(state);
        match state
            .event_loop
            .watch_path(&dir, WATCH_MASK, move |_| on_event(&weak))
        {
            Ok(registration) => registrations.push(registration),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(registrations)
}

fn on_event(weak: &Weak<WatchState>) {
    let Some(state) = weak.upgrade() else {
        return;
    };
    state.theme.invalidate();
    if state.scheduled.replace(true) {
        return;
    }
    let weak = weak.clone();
    let idle = state.event_loop.add_idle(move || {
        let Some(state) = weak.upgrade() else {
            return;
        };
        state.scheduled.set(false);
        if let Some(registration) = state.idle.borrow_mut().take() {
            registration.detach();
        }
        match arm(&state) {
            Ok(registrations) => {
                let old = std::mem::replace(&mut *state.registrations.borrow_mut(), registrations);
                drop(old);
            }
            Err(error) => log::warn!("cannot re-arm the icon theme watches: {error}"),
        }
        let changed = state.changed.clone();
        (changed.borrow_mut())();
    });
    *state.idle.borrow_mut() = Some(idle);
}

pub(crate) fn watch(
    theme: &IconTheme,
    event_loop: &EventLoop,
    changed: impl FnMut() + 'static,
) -> std::io::Result<ThemeWatch> {
    let state = Rc::new(WatchState {
        theme: theme.clone(),
        event_loop: event_loop.clone(),
        changed: Rc::new(RefCell::new(changed)),
        registrations: RefCell::new(Vec::new()),
        scheduled: Cell::new(false),
        idle: RefCell::new(None),
    });
    let registrations = arm(&state)?;
    *state.registrations.borrow_mut() = registrations;
    Ok(ThemeWatch { state })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(kind: DirKind, size: i64, scale: i64, min: i64, max: i64, threshold: i64) -> IconDir {
        IconDir {
            name: String::new(),
            size,
            scale,
            kind,
            min_size: min,
            max_size: max,
            threshold,
        }
    }

    #[test]
    fn matches_size_by_type() {
        let fixed = dir(DirKind::Fixed, 48, 1, 48, 48, 2);
        assert!(fixed.matches(48, 1));
        assert!(!fixed.matches(47, 1));
        assert!(!fixed.matches(48, 2));
        let scalable = dir(DirKind::Scalable, 64, 1, 16, 256, 2);
        assert!(scalable.matches(16, 1) && scalable.matches(256, 1));
        assert!(!scalable.matches(257, 1));
        let threshold = dir(DirKind::Threshold, 32, 1, 32, 32, 2);
        assert!(threshold.matches(30, 1) && threshold.matches(34, 1));
        assert!(!threshold.matches(29, 1) && !threshold.matches(35, 1));
    }

    #[test]
    fn distance_as_the_specification_writes_it() {
        assert_eq!(dir(DirKind::Fixed, 48, 1, 48, 48, 2).distance(32, 1), 16);
        assert_eq!(dir(DirKind::Fixed, 24, 2, 24, 24, 2).distance(32, 1), 16);
        let scalable = dir(DirKind::Scalable, 64, 1, 16, 128, 2);
        assert_eq!(scalable.distance(8, 1), 8);
        assert_eq!(scalable.distance(200, 1), 72);
        assert_eq!(scalable.distance(100, 1), 0);
        let threshold = dir(DirKind::Threshold, 32, 1, 32, 32, 2);
        assert_eq!(threshold.distance(16, 1), 16);
        assert_eq!(threshold.distance(48, 1), 16);
        assert_eq!(threshold.distance(33, 1), 0);
        // Scale 2 directory, size 16 at scale 2 = 32 device pixels.
        assert_eq!(dir(DirKind::Threshold, 16, 2, 16, 16, 2).distance(16, 2), 0);
    }

    #[test]
    fn index_parsing() {
        let index = parse_index(
            "# comment\n[Icon Theme]\nName=Test\nInherits=a, b,,c\n\
             Directories=16x16/apps,scalable/apps,bad,16x16/apps\nScaledDirectories=16x16@2/apps\n\
             [16x16/apps]\nSize=16\nType=Fixed\n[scalable/apps]\nSize=64\nType=Scalable\nMinSize=8\nMaxSize=512\n\
             [bad]\nType=Fixed\n[16x16@2/apps]\nSize=16\nScale=2\n",
        );
        assert_eq!(index.inherits, ["a", "b", "c"]);
        let names: Vec<&str> = index.dirs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["16x16/apps", "scalable/apps", "16x16@2/apps"]);
        assert_eq!(index.dirs[0].kind, DirKind::Fixed);
        assert_eq!((index.dirs[1].min_size, index.dirs[1].max_size), (8, 512));
        let scaled = &index.dirs[2];
        assert_eq!(scaled.kind, DirKind::Threshold);
        assert_eq!(
            (scaled.scale, scaled.threshold, scaled.min_size),
            (2, 2, 16)
        );
    }
}
