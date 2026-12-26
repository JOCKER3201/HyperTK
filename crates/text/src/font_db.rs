//! HyperTK, no upstream counterpart: the font database.
//!
//! Faces come from fontconfig's configuration files (only `<dir>`,
//! `<include>` and `<alias>` are used; fontconfig itself is not linked),
//! from directory scans and from memory. Matching follows the CSS Fonts
//! level 4 font matching algorithm (width, then style, then weight).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};

use skrifa::raw::{FileRef, TableProvider};

use crate::fc_match::{FcPattern, FcRule, Skipped, apply_rules, marker_index, split_matches};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

/// An OpenType tag (`wght`, `liga`, `Latn`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Tag(pub [u8; 4]);

impl Tag {
    /// A tag from four bytes.
    pub const fn new(bytes: &[u8; 4]) -> Tag {
        Tag(*bytes)
    }

    pub(crate) fn to_skrifa(self) -> skrifa::Tag {
        skrifa::Tag::new(&self.0)
    }
}

/// A face in the database.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FaceId(pub u32);

/// Font weight (CSS / OpenType `usWeightClass`, 1..=1000).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Weight(pub u16);

impl Weight {
    /// 100.
    pub const THIN: Weight = Weight(100);
    /// 300.
    pub const LIGHT: Weight = Weight(300);
    /// 400.
    pub const NORMAL: Weight = Weight(400);
    /// 500.
    pub const MEDIUM: Weight = Weight(500);
    /// 600.
    pub const SEMIBOLD: Weight = Weight(600);
    /// 700.
    pub const BOLD: Weight = Weight(700);
    /// 900.
    pub const BLACK: Weight = Weight(900);
}

impl Default for Weight {
    fn default() -> Self {
        Weight::NORMAL
    }
}

/// Font width in percent of normal (OpenType `wdth`; 50..=200).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Width(pub u16);

impl Width {
    /// 100 %.
    pub const NORMAL: Width = Width(100);
}

impl Default for Width {
    fn default() -> Self {
        Width::NORMAL
    }
}

/// Slant.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Style {
    /// Upright.
    #[default]
    Normal,
    /// Italic.
    Italic,
    /// Oblique.
    Oblique,
}

/// A family in a query: a name or a generic family resolved through the
/// aliases of fontconfig's configuration.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    /// A family name (`Google Sans Flex`, `Material Symbols Rounded`).
    Name(String),
    /// `sans-serif`.
    SansSerif,
    /// `serif`.
    Serif,
    /// `monospace`.
    Monospace,
    /// `emoji`.
    Emoji,
    /// `system-ui`.
    SystemUi,
}

impl Family {
    /// The fontconfig name of a generic family, `None` for names.
    fn generic_name(&self) -> Option<&'static str> {
        match self {
            Family::Name(_) => None,
            Family::SansSerif => Some("sans-serif"),
            Family::Serif => Some("serif"),
            Family::Monospace => Some("monospace"),
            Family::Emoji => Some("emoji"),
            Family::SystemUi => Some("system-ui"),
        }
    }
}

/// Maps the names fontconfig uses for generic families to ours.
fn generic_key(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "sans-serif" | "sans" => Some("sans-serif"),
        "serif" => Some("serif"),
        "monospace" | "mono" => Some("monospace"),
        "emoji" => Some("emoji"),
        "system-ui" => Some("system-ui"),
        _ => None,
    }
}

/// Aliases used when the configuration names none for a generic family.
const DEFAULT_ALIASES: &[(&str, &[&str])] = &[
    ("sans-serif", &["Noto Sans", "DejaVu Sans"]),
    ("serif", &["Noto Serif", "DejaVu Serif"]),
    ("monospace", &["Noto Sans Mono", "DejaVu Sans Mono"]),
    ("emoji", &["Noto Color Emoji"]),
];

/// A variation axis of a variable face.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Axis {
    /// The axis tag.
    pub tag: Tag,
    /// Minimum.
    pub min: f32,
    /// Default.
    pub default: f32,
    /// Maximum.
    pub max: f32,
}

/// What the database knows about a face.
#[derive(Clone, Debug)]
pub struct FaceInfo {
    /// Its id.
    pub id: FaceId,
    /// The file, `None` for faces added from memory.
    pub path: Option<PathBuf>,
    /// Index in a collection (`.ttc`).
    pub index: u32,
    /// Family names (typographic family first).
    pub families: Vec<String>,
    /// PostScript name.
    pub postscript_name: String,
    /// Weight (default instance for variable faces).
    pub weight: Weight,
    /// Width.
    pub width: Width,
    /// Style.
    pub style: Style,
    /// Fixed pitch.
    pub monospace: bool,
    /// Variation axes.
    pub axes: Vec<Axis>,
    /// Has colour glyphs (COLR or CBDT).
    pub color: bool,
}

impl FaceInfo {
    fn axis(&self, tag: &[u8; 4]) -> Option<&Axis> {
        self.axes.iter().find(|a| &a.tag.0 == tag)
    }

    /// The weight range the face covers (its `wght` axis, else its weight).
    fn weight_range(&self) -> (f32, f32) {
        match self.axis(b"wght") {
            Some(a) => (a.min, a.max),
            None => (self.weight.0 as f32, self.weight.0 as f32),
        }
    }

    /// The width range the face covers (its `wdth` axis, else its width).
    fn width_range(&self) -> (f32, f32) {
        match self.axis(b"wdth") {
            Some(a) => (a.min, a.max),
            None => (self.width.0 as f32, self.width.0 as f32),
        }
    }
}

/// A read-only private mapping of a whole file.
struct Mmap {
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping is read-only and owned by this value; sharing the
// pointer between threads only ever allows reads.
unsafe impl Send for Mmap {}
// SAFETY: as above, no interior mutability.
unsafe impl Sync for Mmap {}

impl Mmap {
    fn map(path: &Path) -> io::Result<Mmap> {
        let file = File::open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "file too large"))?;
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty file"));
        }
        // SAFETY: a fresh private read-only mapping of a file we opened; the
        // kernel picks the address. Font files are not expected to be
        // truncated while mapped (the same assumption fontconfig and every
        // font stack make).
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                len,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::PRIVATE,
                &file,
                0,
            )?
        };
        let ptr = NonNull::new(ptr.cast::<u8>())
            .ok_or_else(|| io::Error::other("mmap returned a null pointer"))?;
        Ok(Mmap { ptr, len })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `ptr` points at `len` mapped readable bytes that live
        // until `self` is dropped.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for Mmap {
    fn drop(&mut self) {
        // SAFETY: unmapping exactly the region mapped in `map`; no borrow
        // of it outlives `self`.
        unsafe {
            let _ = rustix::mm::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

#[derive(Clone)]
enum Bytes {
    Mapped(Arc<Mmap>),
    Owned(Arc<[u8]>),
}

impl Bytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Bytes::Mapped(m) => m.bytes(),
            Bytes::Owned(b) => b,
        }
    }
}

/// A face's bytes (mapped or owned), cheap to clone, `Send + Sync`.
#[derive(Clone)]
pub struct FontData {
    bytes: Bytes,
    index: u32,
}

impl FontData {
    /// The bytes of the whole file.
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    /// The face index in the file.
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The face, parsed.
    pub(crate) fn font_ref(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(self.bytes(), self.index).ok()
    }
}

impl std::fmt::Debug for FontData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontData")
            .field("len", &self.bytes().len())
            .field("index", &self.index)
            .finish()
    }
}

/// A font query.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FontQuery {
    /// Families in order of preference.
    pub families: Vec<Family>,
    /// Weight.
    pub weight: Weight,
    /// Width.
    pub width: Width,
    /// Style.
    pub style: Style,
}

impl Default for FontQuery {
    fn default() -> Self {
        FontQuery {
            families: vec![Family::SansSerif],
            weight: Weight::NORMAL,
            width: Width::NORMAL,
            style: Style::Normal,
        }
    }
}

/// A file the database knows, mapped on first use.
struct Source {
    path: Option<PathBuf>,
    bytes: OnceLock<Option<Bytes>>,
}

/// An `<alias>`: (family, prefer, accept, default).
pub(crate) type FcAlias = (String, Vec<String>, Vec<String>, Vec<String>);

/// Substitutes of a family: (prefer, accept, default).
type AliasLists = (Vec<String>, Vec<String>, Vec<String>);

/// The directories, aliases and pattern rules read from fontconfig's
/// configuration.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct FcConfig {
    /// Font directories, in order.
    pub(crate) dirs: Vec<PathBuf>,
    /// `(family, prefer, accept, default)` in file order.
    pub(crate) aliases: Vec<FcAlias>,
    /// `<match target="pattern">` rules in configuration order
    /// (`crate::fc_match`).
    pub(crate) rules: Vec<FcRule>,
}

/// The environment that resolves fontconfig paths.
#[derive(Clone, Debug, Default)]
pub(crate) struct FcEnv {
    pub(crate) home: Option<PathBuf>,
    pub(crate) xdg_data_home: Option<PathBuf>,
    pub(crate) xdg_config_home: Option<PathBuf>,
    pub(crate) fontconfig_path: Option<PathBuf>,
    pub(crate) cwd: Option<PathBuf>,
}

fn non_empty_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl FcEnv {
    pub(crate) fn from_process() -> FcEnv {
        FcEnv {
            home: non_empty_var("HOME"),
            xdg_data_home: non_empty_var("XDG_DATA_HOME"),
            xdg_config_home: non_empty_var("XDG_CONFIG_HOME"),
            fontconfig_path: non_empty_var("FONTCONFIG_PATH"),
            cwd: std::env::current_dir().ok(),
        }
    }

    /// `~` and `~/...` from `$HOME`; `None` when `$HOME` is unset.
    fn expand_tilde(&self, path: &str) -> Option<PathBuf> {
        if path == "~" {
            return self.home.clone();
        }
        match path.strip_prefix("~/") {
            Some(rest) => self.home.as_ref().map(|h| h.join(rest)),
            None => Some(PathBuf::from(path)),
        }
    }

    fn xdg_base(&self, value: &Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
        match value {
            Some(v) if v.is_absolute() => Some(v.clone()),
            _ => self.home.as_ref().map(|h| h.join(fallback)),
        }
    }

    /// Resolves a `<dir>` or `<include>` path as fontconfig does.
    pub(crate) fn resolve(
        &self,
        path: &str,
        prefix: fontconfig_parser::DirPrefix,
        include: bool,
        config_file: &Path,
    ) -> Option<PathBuf> {
        use fontconfig_parser::DirPrefix;
        let expanded = self.expand_tilde(path.trim())?;
        if expanded.is_absolute() {
            return Some(expanded);
        }
        match prefix {
            DirPrefix::Xdg => {
                let base = if include {
                    self.xdg_base(&self.xdg_config_home, ".config")
                } else {
                    self.xdg_base(&self.xdg_data_home, ".local/share")
                };
                base.map(|b| b.join(expanded))
            }
            DirPrefix::Relative => Some(
                config_file
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join(expanded),
            ),
            DirPrefix::Default if include => {
                // fontconfig: relative includes are relative to the
                // configuration directory.
                let base = self
                    .fontconfig_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("/etc/fonts"));
                Some(base.join(expanded))
            }
            DirPrefix::Default | DirPrefix::Cwd => {
                Some(self.cwd.clone().unwrap_or_default().join(expanded))
            }
        }
    }
}

/// Reads a configuration file and its includes.
pub(crate) fn read_fontconfig(config_file: &Path, env: &FcEnv) -> io::Result<FcConfig> {
    let mut config = FcConfig::default();
    let mut seen = HashSet::new();
    read_fontconfig_file(config_file, env, &mut config, &mut seen, 0, true)?;
    Ok(config)
}

fn read_fontconfig_file(
    file: &Path,
    env: &FcEnv,
    config: &mut FcConfig,
    seen: &mut HashSet<PathBuf>,
    depth: u32,
    top: bool,
) -> io::Result<()> {
    if depth > 16 {
        return Ok(());
    }
    let canonical = std::fs::canonicalize(file)?;
    if !seen.insert(canonical) {
        return Ok(());
    }
    let text = std::fs::read_to_string(file)?;
    read_fontconfig_text(&text, file, env, config, seen, depth, top)
}

/// Applies a configuration file's text (`file` resolves its relative paths
/// and names it in messages).
pub(crate) fn read_fontconfig_text(
    text: &str,
    file: &Path,
    env: &FcEnv,
    config: &mut FcConfig,
    seen: &mut HashSet<PathBuf>,
    depth: u32,
    top: bool,
) -> io::Result<()> {
    use fontconfig_parser::ConfigPart;
    // `<match>` elements are read by `crate::fc_match` (fontconfig-parser
    // rejects whole files for constructs it does not know); a marker keeps
    // each one's place among the other elements.
    let (text, mut rules) = match split_matches(text) {
        Some((rest, rules)) => (rest, rules),
        None => (text.to_owned(), Vec::new()),
    };
    let parts = match fontconfig_parser::parse_config_parts(&text) {
        Ok(parts) => parts,
        Err(e) => {
            let err = io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", file.display()),
            );
            if top {
                return Err(err);
            }
            log::warn!("ignoring fontconfig file: {err}");
            return Ok(());
        }
    };
    for part in parts {
        match part {
            ConfigPart::Dir(dir) => {
                if let Some(path) = env.resolve(&dir.path, dir.prefix, false, file)
                    && !config.dirs.contains(&path)
                {
                    config.dirs.push(path);
                }
            }
            ConfigPart::ResetDirs => config.dirs.clear(),
            ConfigPart::Description(text) => {
                let Some(index) = marker_index(&text) else {
                    continue;
                };
                let Some(rule) = rules.get_mut(index) else {
                    continue;
                };
                match std::mem::replace(rule, Err(Skipped::NotPattern)) {
                    Ok(rule) => config.rules.push(rule),
                    Err(Skipped::NotPattern) => {}
                    Err(Skipped::Unsupported(why)) => {
                        log::debug!("{}: skipping a <match> rule ({why})", file.display())
                    }
                }
            }
            ConfigPart::Alias(alias) => config.aliases.push((
                alias.alias.trim().to_owned(),
                alias.prefer,
                alias.accept,
                alias.default,
            )),
            ConfigPart::Include(include) => {
                let Some(path) = env.resolve(&include.path, include.prefix, true, file) else {
                    continue;
                };
                if path.is_dir() {
                    let mut files: Vec<PathBuf> = match std::fs::read_dir(&path) {
                        Ok(rd) => rd
                            .filter_map(|e| e.ok().map(|e| e.path()))
                            .filter(|p| {
                                p.extension().is_some_and(|e| e == "conf")
                                    && p.file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n.as_bytes()[0].is_ascii_digit())
                            })
                            .collect(),
                        Err(e) => {
                            if !include.ignore_missing {
                                log::warn!("fontconfig include {}: {e}", path.display());
                            }
                            continue;
                        }
                    };
                    files.sort();
                    for f in files {
                        if let Err(e) =
                            read_fontconfig_file(&f, env, config, seen, depth + 1, false)
                        {
                            log::warn!("fontconfig include {}: {e}", f.display());
                        }
                    }
                } else if path.exists() {
                    if let Err(e) = read_fontconfig_file(&path, env, config, seen, depth + 1, false)
                    {
                        log::warn!("fontconfig include {}: {e}", path.display());
                    }
                } else if !include.ignore_missing {
                    log::warn!("fontconfig include {} is missing", path.display());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The CSS matching key of a face for a query; smaller is better, compared
/// lexicographically (width first, then style, then weight).
type MatchKey = (u8, u32, u8, u8, u32);

fn width_key(desired: f32, range: (f32, f32)) -> (u8, u32) {
    let eff = desired.clamp(range.0, range.1);
    let d = ((eff - desired).abs() * 100.0) as u32;
    if desired <= 100.0 {
        if eff <= desired { (0, d) } else { (1, d) }
    } else if eff >= desired {
        (0, d)
    } else {
        (1, d)
    }
}

fn style_key(desired: Style, style: Style) -> u8 {
    let order: [Style; 3] = match desired {
        Style::Italic => [Style::Italic, Style::Oblique, Style::Normal],
        Style::Oblique => [Style::Oblique, Style::Italic, Style::Normal],
        Style::Normal => [Style::Normal, Style::Oblique, Style::Italic],
    };
    order.iter().position(|s| *s == style).unwrap_or(3) as u8
}

fn weight_key(desired: f32, range: (f32, f32)) -> (u8, u32) {
    let eff = desired.clamp(range.0, range.1);
    let d = ((eff - desired).abs() * 100.0) as u32;
    if (400.0..=500.0).contains(&desired) {
        if eff >= desired && eff <= 500.0 {
            (0, d)
        } else if eff < desired {
            (1, d)
        } else {
            (2, d)
        }
    } else if desired < 400.0 {
        if eff <= desired { (0, d) } else { (1, d) }
    } else if eff >= desired {
        (0, d)
    } else {
        (1, d)
    }
}

fn match_key(face: &FaceInfo, query: &FontQuery) -> MatchKey {
    let (w0, w1) = width_key(query.width.0 as f32, face.width_range());
    let s = style_key(query.style, face.style);
    let (g0, g1) = weight_key(query.weight.0 as f32, face.weight_range());
    (w0, w1, s, g0, g1)
}

/// The font database. `Send`; owned by the main thread in the toolkit.
pub struct FontDb {
    faces: Vec<FaceInfo>,
    face_source: Vec<usize>,
    sources: Vec<Source>,
    /// Lower-case family name → faces.
    families: HashMap<String, Vec<FaceId>>,
    /// Generic family (fontconfig name) → family names.
    generic_aliases: HashMap<&'static str, Vec<String>>,
    /// Lower-case family name → substitutes, from `<alias>`.
    name_aliases: HashMap<String, Vec<String>>,
    /// fontconfig's `<match target="pattern">` rules, applied to every
    /// query's family list before it is resolved.
    rules: Vec<FcRule>,
    /// Canonical paths of the files already added.
    files: HashSet<PathBuf>,
    fallback_cache: Mutex<HashMap<(char, FontQuery), Option<FaceId>>>,
}

impl Default for FontDb {
    fn default() -> Self {
        FontDb::new()
    }
}

const MAX_ALIAS_DEPTH: u32 = 8;
const FALLBACK_CACHE_LIMIT: usize = 4096;

impl FontDb {
    /// An empty database.
    pub fn new() -> FontDb {
        FontDb {
            faces: Vec::new(),
            face_source: Vec::new(),
            sources: Vec::new(),
            families: HashMap::new(),
            generic_aliases: HashMap::new(),
            name_aliases: HashMap::new(),
            rules: Vec::new(),
            files: HashSet::new(),
            fallback_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Reads fontconfig's configuration (`$FONTCONFIG_FILE`, else
    /// `$FONTCONFIG_PATH/fonts.conf`, else `/etc/fonts/fonts.conf`, with its
    /// includes; `~` from `$HOME`, `prefix="xdg"` from `$XDG_DATA_HOME` and
    /// `$XDG_CONFIG_HOME`), scans its `<dir>`s and records its generic
    /// family aliases (`<alias><family>sans-serif</family><prefer>...`).
    pub fn load_system_fonts(&mut self) -> io::Result<()> {
        let env = FcEnv::from_process();
        let file = if let Some(file) = non_empty_var("FONTCONFIG_FILE") {
            if file.is_absolute() {
                file
            } else {
                env.fontconfig_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("/etc/fonts"))
                    .join(file)
            }
        } else if let Some(dir) = &env.fontconfig_path {
            dir.join("fonts.conf")
        } else {
            PathBuf::from("/etc/fonts/fonts.conf")
        };
        self.load_fontconfig_with(&file, &env)
    }

    /// As [`FontDb::load_system_fonts`] for one configuration file.
    pub fn load_fontconfig(&mut self, config_file: &Path) -> io::Result<()> {
        self.load_fontconfig_with(config_file, &FcEnv::from_process())
    }

    pub(crate) fn load_fontconfig_with(
        &mut self,
        config_file: &Path,
        env: &FcEnv,
    ) -> io::Result<()> {
        let config = read_fontconfig(config_file, env)?;
        self.apply_aliases(&config);
        self.rules.extend(config.rules.iter().cloned());
        for dir in &config.dirs {
            match self.add_dir(dir) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => log::warn!("font directory {}: {e}", dir.display()),
            }
        }
        Ok(())
    }

    fn apply_aliases(&mut self, config: &FcConfig) {
        // fontconfig semantics: `prefer` goes before the family (earlier
        // rules first), `accept` after it, `default` at the end.
        let mut generic: HashMap<&'static str, AliasLists> = HashMap::new();
        let mut names: HashMap<String, AliasLists> = HashMap::new();
        for (family, prefer, accept, default) in &config.aliases {
            let entry = match generic_key(family) {
                Some(key) => generic.entry(key).or_default(),
                None => names.entry(family.to_lowercase()).or_default(),
            };
            for (list, add) in [
                (&mut entry.0, prefer),
                (&mut entry.1, accept),
                (&mut entry.2, default),
            ] {
                for f in add {
                    let f = f.trim().to_owned();
                    if !f.is_empty() && !list.contains(&f) {
                        list.push(f);
                    }
                }
            }
        }
        for (key, (p, a, d)) in generic {
            let list = self.generic_aliases.entry(key).or_default();
            for f in p.into_iter().chain(a).chain(d) {
                if generic_key(&f) != Some(key) && !list.contains(&f) {
                    list.push(f);
                }
            }
        }
        for (key, (p, a, d)) in names {
            let list = self.name_aliases.entry(key.clone()).or_default();
            for f in p.into_iter().chain(a).chain(d) {
                if f.to_lowercase() != key && !list.contains(&f) {
                    list.push(f);
                }
            }
        }
        self.clear_fallback_cache();
    }

    fn clear_fallback_cache(&mut self) {
        match self.fallback_cache.get_mut() {
            Ok(cache) => cache.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
    }

    /// Scans a directory recursively for `.ttf`, `.otf`, `.ttc`, `.otc`;
    /// returns the number of faces added.
    pub fn add_dir(&mut self, dir: &Path) -> io::Result<usize> {
        let mut visited = HashSet::new();
        let mut files = Vec::new();
        collect_font_files(dir, &mut visited, &mut files, 0)?;
        let mut count = 0;
        for file in files {
            match self.add_file(&file) {
                Ok(ids) => count += ids.len(),
                Err(e) => log::debug!("skipping font file {}: {e}", file.display()),
            }
        }
        Ok(count)
    }

    /// Adds every face of a file.
    pub fn add_file(&mut self, path: &Path) -> io::Result<Vec<FaceId>> {
        let canonical = std::fs::canonicalize(path)?;
        if self.files.contains(&canonical) {
            return Ok(Vec::new());
        }
        let map = Mmap::map(path)?;
        let ids = self.add_source(Some(path.to_path_buf()), map.bytes(), None)?;
        // The scan mapping is dropped here; `data` maps again on first use.
        self.files.insert(canonical);
        Ok(ids)
    }

    /// Adds every face of font data in memory (bundled fonts).
    pub fn add_data(&mut self, data: Arc<[u8]>) -> io::Result<Vec<FaceId>> {
        let bytes = Bytes::Owned(data.clone());
        self.add_source(None, &data, Some(bytes))
    }

    fn add_source(
        &mut self,
        path: Option<PathBuf>,
        bytes: &[u8],
        owned: Option<Bytes>,
    ) -> io::Result<Vec<FaceId>> {
        let invalid = |e: skrifa::raw::ReadError| {
            io::Error::new(io::ErrorKind::InvalidData, format!("not a font: {e}"))
        };
        let fonts: Vec<(u32, FontRef<'_>)> = match FileRef::new(bytes).map_err(invalid)? {
            FileRef::Font(f) => vec![(0, f)],
            FileRef::Collection(c) => (0..c.len())
                .filter_map(|i| c.get(i).ok().map(|f| (i, f)))
                .collect(),
        };
        let source = self.sources.len();
        let mut ids = Vec::new();
        for (index, font) in fonts {
            let id = FaceId(self.faces.len() as u32);
            let Some(info) = face_info(&font, path.clone(), index, id) else {
                continue;
            };
            for family in &info.families {
                self.families
                    .entry(family.to_lowercase())
                    .or_default()
                    .push(id);
            }
            self.faces.push(info);
            self.face_source.push(source);
            ids.push(id);
        }
        if ids.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "no usable face"));
        }
        let lock = OnceLock::new();
        if let Some(owned) = owned {
            let _ = lock.set(Some(owned));
        }
        self.sources.push(Source { path, bytes: lock });
        self.clear_fallback_cache();
        Ok(ids)
    }

    /// Sets the families a generic family resolves to, in order.
    pub fn set_alias(&mut self, generic: Family, families: Vec<String>) {
        match &generic {
            Family::Name(name) => match generic_key(name) {
                Some(key) => {
                    self.generic_aliases.insert(key, families);
                }
                None => {
                    self.name_aliases.insert(name.to_lowercase(), families);
                }
            },
            other => {
                if let Some(key) = other.generic_name() {
                    self.generic_aliases.insert(key, families);
                }
            }
        }
        self.clear_fallback_cache();
    }

    /// Every face.
    pub fn faces(&self) -> Vec<&FaceInfo> {
        self.faces.iter().collect()
    }

    /// One face.
    pub fn face(&self, id: FaceId) -> Option<&FaceInfo> {
        self.faces.get(id.0 as usize)
    }

    /// A face's data, loaded (mapped) on first use.
    pub fn data(&self, id: FaceId) -> Option<FontData> {
        let face = self.faces.get(id.0 as usize)?;
        let source = &self.sources[self.face_source[id.0 as usize]];
        let bytes = source
            .bytes
            .get_or_init(|| {
                let path = source.path.as_ref()?;
                match Mmap::map(path) {
                    Ok(m) => Some(Bytes::Mapped(Arc::new(m))),
                    Err(e) => {
                        log::warn!("cannot map font {}: {e}", path.display());
                        None
                    }
                }
            })
            .clone()?;
        Some(FontData {
            bytes,
            index: face.index,
        })
    }

    /// Whether a face maps `ch` to a glyph.
    pub(crate) fn has_char(&self, id: FaceId, ch: char) -> bool {
        self.data(id)
            .and_then(|d| d.font_ref().and_then(|f| f.charmap().map(ch)))
            .is_some()
    }

    /// The family names a family resolves to, in order.
    fn resolve_family(&self, family: &Family, out: &mut Vec<String>, depth: u32) {
        if depth > MAX_ALIAS_DEPTH {
            return;
        }
        let key = match family {
            Family::Name(name) => match generic_key(name) {
                Some(key) => key,
                None => {
                    // A name met before was expanded then: expanding it
                    // again adds nothing, and fontconfig's alias graph is
                    // dense and cyclic, so re-expansion is exponential.
                    if out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
                        return;
                    }
                    out.push(name.clone());
                    if let Some(subs) = self.name_aliases.get(&name.to_lowercase()) {
                        for s in subs {
                            self.resolve_family(&Family::Name(s.clone()), out, depth + 1);
                        }
                    }
                    return;
                }
            },
            Family::SystemUi if !self.generic_aliases.contains_key("system-ui") => "sans-serif",
            other => other.generic_name().unwrap_or("sans-serif"),
        };
        let list: Vec<String> = match self.generic_aliases.get(key) {
            Some(list) if !list.is_empty() => list.clone(),
            _ => DEFAULT_ALIASES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, l)| l.iter().map(|s| (*s).to_owned()).collect())
                .unwrap_or_default(),
        };
        for name in list {
            if generic_key(&name).is_some() {
                continue;
            }
            self.resolve_family(&Family::Name(name), out, depth + 1);
        }
    }

    fn faces_of(&self, name: &str) -> &[FaceId] {
        self.families
            .get(&name.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Faces sorted by how well they match (best first).
    fn ranked(&self, faces: &[FaceId], query: &FontQuery) -> Vec<FaceId> {
        let mut v: Vec<(MatchKey, FaceId)> = faces
            .iter()
            .filter_map(|id| self.face(*id).map(|f| (match_key(f, query), *id)))
            .collect();
        v.sort();
        v.into_iter().map(|(_, id)| id).collect()
    }

    fn best(&self, faces: &[FaceId], query: &FontQuery) -> Option<FaceId> {
        faces
            .iter()
            .filter_map(|id| self.face(*id).map(|f| (match_key(f, query), *id)))
            .min()
            .map(|(_, id)| id)
    }

    /// The query's families after fontconfig's pattern rules (the list
    /// unchanged without rules).
    fn query_families(&self, query: &FontQuery) -> Vec<Family> {
        if self.rules.is_empty() {
            return query.families.clone();
        }
        let mut pattern = FcPattern::with_families(query.families.iter().map(|f| match f {
            Family::Name(name) => name.clone(),
            generic => generic.generic_name().unwrap_or("sans-serif").to_owned(),
        }));
        apply_rules(&self.rules, &mut pattern);
        pattern
            .families()
            .into_iter()
            .map(|name| match generic_key(&name) {
                Some("sans-serif") => Family::SansSerif,
                Some("serif") => Family::Serif,
                Some("monospace") => Family::Monospace,
                Some("emoji") => Family::Emoji,
                Some("system-ui") => Family::SystemUi,
                _ => Family::Name(name),
            })
            .collect()
    }

    /// The family names of a query (after the pattern rules), then of
    /// `sans-serif`.
    fn query_names(&self, query: &FontQuery) -> Vec<String> {
        let mut names = Vec::new();
        for family in &self.query_families(query) {
            self.resolve_family(family, &mut names, 0);
        }
        self.resolve_family(&Family::SansSerif, &mut names, 0);
        names
    }

    /// The best face for a query: the first family (generic ones through
    /// their aliases) that has faces, then the closest width, style and
    /// weight by the CSS font matching rules; a variable face matches any
    /// weight and width its axes cover. When no family has faces,
    /// `sans-serif`'s, then the closest face of all.
    pub fn query(&self, query: &FontQuery) -> Option<FaceId> {
        for name in self.query_names(query) {
            let faces = self.faces_of(&name);
            if !faces.is_empty() {
                return self.best(faces, query);
            }
        }
        let all: Vec<FaceId> = self
            .faces
            .iter()
            .filter(|f| !f.color)
            .map(|f| f.id)
            .collect();
        self.best(&all, query)
            .or_else(|| self.faces.first().map(|f| f.id))
    }

    /// A face that has a glyph for `ch`, preferring faces close to `query`
    /// (the fallback chain of shaping).
    pub fn fallback(&self, ch: char, query: &FontQuery) -> Option<FaceId> {
        let key = (ch, query.clone());
        if let Ok(cache) = self.fallback_cache.lock()
            && let Some(hit) = cache.get(&key)
        {
            return *hit;
        }
        let found = self.find_fallback(ch, query);
        if let Ok(mut cache) = self.fallback_cache.lock() {
            if cache.len() >= FALLBACK_CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(key, found);
        }
        found
    }

    fn find_fallback(&self, ch: char, query: &FontQuery) -> Option<FaceId> {
        let mut tried = HashSet::new();
        let mut names = self.query_names(query);
        if is_emoji(ch) {
            // Pictographs prefer the emoji family over any other face.
            self.resolve_family(&Family::Emoji, &mut names, 0);
        }
        for name in names {
            for id in self.ranked(self.faces_of(&name), query) {
                if tried.insert(id) && self.has_char(id, ch) {
                    return Some(id);
                }
            }
        }
        // Any face: closest style first, colour faces last.
        let mut all: Vec<(bool, MatchKey, FaceId)> = self
            .faces
            .iter()
            .filter(|f| !tried.contains(&f.id))
            .map(|f| (f.color, match_key(f, query), f.id))
            .collect();
        all.sort();
        all.into_iter()
            .map(|(_, _, id)| id)
            .find(|id| self.has_char(*id, ch))
    }

    #[cfg(test)]
    pub(crate) fn push_synthetic(&mut self, mut info: FaceInfo) -> FaceId {
        let id = FaceId(self.faces.len() as u32);
        info.id = id;
        for family in &info.families {
            self.families
                .entry(family.to_lowercase())
                .or_default()
                .push(id);
        }
        self.faces.push(info);
        self.face_source.push(self.sources.len());
        self.sources.push(Source {
            path: None,
            bytes: OnceLock::new(),
        });
        id
    }
}

/// Characters shown as emoji by default (the main pictographic blocks).
fn is_emoji(ch: char) -> bool {
    matches!(ch as u32,
        0x1f000..=0x1faff | 0x2600..=0x27bf | 0x2b00..=0x2bff)
}

fn collect_font_files(
    dir: &Path,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    depth: u32,
) -> io::Result<()> {
    if depth > 32 {
        return Ok(());
    }
    let canonical = std::fs::canonicalize(dir)?;
    if !visited.insert(canonical) {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Err(e) = collect_font_files(&path, visited, out, depth + 1) {
                log::debug!("skipping {}: {e}", path.display());
            }
        } else if meta.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            if matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc" | "otc")) {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn localized(font: &FontRef<'_>, id: StringId) -> Vec<String> {
    let strings = font.localized_strings(id);
    let mut out = Vec::new();
    if let Some(english) = strings.clone().english_or_first() {
        out.push(english.chars().collect::<String>());
    }
    for s in strings {
        let s: String = s.chars().collect();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

/// Fixed pitch: `post.isFixedPitch`, a monospaced PANOSE proportion, or
/// one advance width for every glyph with an advance.
fn is_fixed_pitch(font: &FontRef<'_>) -> bool {
    if font.post().is_ok_and(|p| p.is_fixed_pitch() != 0) {
        return true;
    }
    if let Ok(os2) = font.os2() {
        let panose = os2.panose_10();
        // Latin text family (2) with proportion "monospaced" (9).
        if panose.len() == 10 && panose[0] == 2 && panose[3] == 9 {
            return true;
        }
    }
    let Ok(hmtx) = font.hmtx() else {
        return false;
    };
    let mut advances = hmtx
        .h_metrics()
        .iter()
        .map(|m| m.advance())
        .filter(|a| *a != 0);
    match advances.next() {
        Some(first) => advances.all(|a| a == first),
        None => false,
    }
}

fn face_info(
    font: &FontRef<'_>,
    path: Option<PathBuf>,
    index: u32,
    id: FaceId,
) -> Option<FaceInfo> {
    let mut families = localized(font, StringId::TYPOGRAPHIC_FAMILY_NAME);
    for f in localized(font, StringId::FAMILY_NAME) {
        if !families.contains(&f) {
            families.push(f);
        }
    }
    if families.is_empty() {
        return None;
    }
    let postscript_name = localized(font, StringId::POSTSCRIPT_NAME)
        .into_iter()
        .next()
        .unwrap_or_default();
    let attributes = font.attributes();
    let weight = attributes.weight.value().round().clamp(1.0, 1000.0) as u16;
    let width = attributes.stretch.percentage().round().clamp(1.0, 1000.0) as u16;
    let style = match attributes.style {
        skrifa::attribute::Style::Normal => Style::Normal,
        skrifa::attribute::Style::Italic => Style::Italic,
        skrifa::attribute::Style::Oblique(_) => Style::Oblique,
    };
    let monospace = is_fixed_pitch(font);
    let axes = font
        .axes()
        .iter()
        .map(|a| Axis {
            tag: Tag(a.tag().to_be_bytes()),
            min: a.min_value(),
            default: a.default_value(),
            max: a.max_value(),
        })
        .collect();
    let color = [b"COLR", b"CBDT", b"sbix"]
        .iter()
        .any(|t| font.table_data(skrifa::Tag::new(t)).is_some());
    Some(FaceInfo {
        id,
        path,
        index,
        families,
        postscript_name,
        weight: Weight(weight),
        width: Width(width),
        style,
        monospace,
        axes,
        color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(family: &str, weight: u16, width: u16, style: Style) -> FaceInfo {
        FaceInfo {
            id: FaceId(0),
            path: None,
            index: 0,
            families: vec![family.to_owned()],
            postscript_name: String::new(),
            weight: Weight(weight),
            width: Width(width),
            style,
            monospace: false,
            axes: Vec::new(),
            color: false,
        }
    }

    fn query(family: &str, weight: u16, width: u16, style: Style) -> FontQuery {
        FontQuery {
            families: vec![Family::Name(family.to_owned())],
            weight: Weight(weight),
            width: Width(width),
            style,
        }
    }

    #[test]
    fn css_weight_rules() {
        let mut db = FontDb::new();
        let w300 = db.push_synthetic(synthetic("A", 300, 100, Style::Normal));
        let w600 = db.push_synthetic(synthetic("A", 600, 100, Style::Normal));
        let w900 = db.push_synthetic(synthetic("A", 900, 100, Style::Normal));
        // 400 wanted, no 400..=500: lighter first (CSS Fonts 4, 5.2 step 4).
        assert_eq!(db.query(&query("A", 400, 100, Style::Normal)), Some(w300));
        // 500 wanted: same rule.
        assert_eq!(db.query(&query("A", 500, 100, Style::Normal)), Some(w300));
        // 700 wanted: heavier first.
        assert_eq!(db.query(&query("A", 700, 100, Style::Normal)), Some(w900));
        // 950 wanted: nothing heavier, lighter descending.
        assert_eq!(db.query(&query("A", 950, 100, Style::Normal)), Some(w900));
        // 200 wanted: lighter descending first, none, then heavier ascending.
        assert_eq!(db.query(&query("A", 200, 100, Style::Normal)), Some(w300));
        assert_eq!(db.query(&query("A", 600, 100, Style::Normal)), Some(w600));
    }

    #[test]
    fn css_weight_prefers_up_to_500() {
        let mut db = FontDb::new();
        let _w350 = db.push_synthetic(synthetic("B", 350, 100, Style::Normal));
        let w500 = db.push_synthetic(synthetic("B", 500, 100, Style::Normal));
        assert_eq!(db.query(&query("B", 400, 100, Style::Normal)), Some(w500));
    }

    #[test]
    fn width_before_style_before_weight() {
        let mut db = FontDb::new();
        let condensed_italic = db.push_synthetic(synthetic("C", 400, 75, Style::Italic));
        let normal_upright_bold = db.push_synthetic(synthetic("C", 700, 100, Style::Normal));
        let normal_italic_light = db.push_synthetic(synthetic("C", 300, 100, Style::Italic));
        // Width wins first: normal width faces only, then italic, then weight.
        assert_eq!(
            db.query(&query("C", 400, 100, Style::Italic)),
            Some(normal_italic_light)
        );
        // Upright wanted: the upright one even though bold.
        assert_eq!(
            db.query(&query("C", 400, 100, Style::Normal)),
            Some(normal_upright_bold)
        );
        // Condensed wanted: narrower first.
        assert_eq!(
            db.query(&query("C", 400, 80, Style::Normal)),
            Some(condensed_italic)
        );
    }

    #[test]
    fn oblique_falls_back_to_italic() {
        let mut db = FontDb::new();
        let _upright = db.push_synthetic(synthetic("D", 400, 100, Style::Normal));
        let italic = db.push_synthetic(synthetic("D", 400, 100, Style::Italic));
        assert_eq!(
            db.query(&query("D", 400, 100, Style::Oblique)),
            Some(italic)
        );
    }

    #[test]
    fn variable_face_covers_axis_range() {
        let mut db = FontDb::new();
        let _static_bold = db.push_synthetic(synthetic("E", 800, 100, Style::Normal));
        let mut var = synthetic("E", 400, 100, Style::Normal);
        var.axes.push(Axis {
            tag: Tag::new(b"wght"),
            min: 100.0,
            default: 400.0,
            max: 700.0,
        });
        let var = db.push_synthetic(var);
        assert_eq!(db.query(&query("E", 650, 100, Style::Normal)), Some(var));
    }

    #[test]
    fn generic_aliases_and_defaults() {
        let mut db = FontDb::new();
        let dejavu = db.push_synthetic(synthetic("DejaVu Sans", 400, 100, Style::Normal));
        let mono = db.push_synthetic(synthetic("Mono X", 400, 100, Style::Normal));
        let q = |f: Family| FontQuery {
            families: vec![f],
            ..FontQuery::default()
        };
        // Default alias: sans-serif → Noto Sans, DejaVu Sans.
        assert_eq!(db.query(&q(Family::SansSerif)), Some(dejavu));
        db.set_alias(Family::Monospace, vec!["Mono X".into()]);
        assert_eq!(db.query(&q(Family::Monospace)), Some(mono));
        // An unknown name falls back to sans-serif.
        assert_eq!(db.query(&q(Family::Name("Nope".into()))), Some(dejavu));
        // A name alias.
        db.set_alias(Family::Name("Code".into()), vec!["Mono X".into()]);
        assert_eq!(db.query(&q(Family::Name("Code".into()))), Some(mono));
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn dense_cyclic_name_aliases_resolve_once_each() {
        // fontconfig's conf.d makes many families alias each other (and
        // themselves through others); each name must be expanded once, or
        // resolution grows exponentially with the alias depth.
        let mut db = FontDb::new();
        let face = db.push_synthetic(synthetic("Target", 400, 100, Style::Normal));
        let names: Vec<String> = (0..12).map(|i| format!("Family {i}")).collect();
        for name in &names {
            let mut subs: Vec<String> = names.iter().filter(|n| *n != name).cloned().collect();
            subs.push("Target".into());
            db.set_alias(Family::Name(name.clone()), subs);
        }
        let start = std::time::Instant::now();
        let mut out = Vec::new();
        db.resolve_family(&Family::Name("Family 0".into()), &mut out, 0);
        assert_eq!(out.len(), names.len() + 1);
        assert_eq!(out[0], "Family 0");
        let query = FontQuery {
            families: vec![Family::Name("Family 3".into())],
            ..FontQuery::default()
        };
        assert_eq!(db.query(&query), Some(face));
        // 11 alternatives per level, 8 levels deep: without the rule the
        // walk visits ~11^8 names.
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn fontconfig_fixture() {
        let env = FcEnv {
            home: Some(PathBuf::from("/nonexistent-home")),
            xdg_data_home: None,
            xdg_config_home: Some(PathBuf::from("/xdg-config")),
            fontconfig_path: None,
            cwd: Some(PathBuf::from("/cwd")),
        };
        let file = fixture("fontconfig/fonts.conf");
        let config = read_fontconfig(&file, &env).unwrap();
        let dir = file.parent().unwrap();
        assert_eq!(
            config.dirs,
            vec![
                PathBuf::from("/usr/share/fonts"),
                dir.join("fonts"),
                PathBuf::from("/nonexistent-home/.fonts"),
                PathBuf::from("/nonexistent-home/.local/share/fonts"),
                PathBuf::from("/cwd/relative-to-cwd"),
                dir.join("conf.d/extra-fonts"),
            ]
        );
        let aliases: Vec<&str> = config.aliases.iter().map(|a| a.0.as_str()).collect();
        // conf.d files in name order, the non-numbered one skipped.
        assert_eq!(
            aliases,
            vec!["sans-serif", "monospace", "Arial", "sans-serif", "emoji"]
        );
        assert_eq!(config.aliases[0].1, vec!["Fixture Sans", "Other Sans"]);
        assert_eq!(config.aliases[2].3, vec!["Liberation Sans"]);

        let mut db = FontDb::new();
        db.apply_aliases(&config);
        assert_eq!(
            db.generic_aliases.get("sans-serif").unwrap(),
            &vec![
                "Fixture Sans".to_owned(),
                "Other Sans".to_owned(),
                "Late Sans".to_owned(),
                "DejaVu Sans".to_owned()
            ]
        );
        assert_eq!(
            db.name_aliases.get("arial").unwrap(),
            &vec!["Liberation Sans".to_owned()]
        );
    }

    #[test]
    fn fontconfig_reset_dirs_and_missing_home() {
        let env = FcEnv::default();
        let file = fixture("fontconfig/reset.conf");
        let config = read_fontconfig(&file, &env).unwrap();
        // `<reset-dirs/>` drops earlier dirs; `~` without $HOME is skipped.
        assert_eq!(
            config.dirs,
            vec![PathBuf::from("/usr/share/fonts/after-reset")]
        );
    }

    #[test]
    fn fontconfig_malformed_is_an_error() {
        let file = fixture("fontconfig/malformed.conf");
        assert!(read_fontconfig(&file, &FcEnv::default()).is_err());
    }

    // fontconfig's `<match>` rules (`crate::fc_match`). The fixtures use the
    // constructs of three standard `conf.d` files that fontconfig-parser
    // rejects; their meaning is taken from `fonts-conf(5)` and `fonts.dtd`:
    // `xsi:nil="true"` marks an empty element, `qual="first"` holds when
    // the first value matches, `qual="all"` holds when every value (also
    // none) matches, `<const>monospace</const>` is genericfamily 3, and
    // `append_last`/`append`/`prepend` insert as the documented table says.

    /// Like `48-guessfamily.conf`: a family name containing "mono" gets
    /// `monospace` appended, and the generic family when it has none (the
    /// test of an empty `<const xsi:nil="true"/>` with `qual="all"`); the
    /// `xsi` prefix is not declared, as in the standard file.
    const GUESS_FAMILY: &str = r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <description>Fixture: guess a generic family from the name</description>
  <!-- a <match> inside a comment is no rule -->
  <match target="pattern">
    <test name="family" compare="contains"><string>mono</string></test>
    <edit name="family" mode="append_last"><string>monospace</string></edit>
  </match>
  <match target="pattern">
    <test name="family" compare="contains"><string>mono</string></test>
    <test qual="all" name="genericfamily" compare="contains"><const xsi:nil="true"/></test>
    <edit name="genericfamily" mode="append"><const>monospace</const></edit>
  </match>
  <match target="pattern">
    <test name="family" compare="contains"><string>sans</string></test>
    <test qual="all" name="family" compare="not_contains"><string>mono</string></test>
    <edit name="family" mode="append_last"><string>sans-serif</string></edit>
  </match>
  <match target="pattern">
    <test name="family" compare="contains"><string>sans</string></test>
    <test qual="all" name="genericfamily" compare="contains"><const xsi:nil="true"/></test>
    <edit name="genericfamily" mode="append"><const>sans-serif</const></edit>
  </match>
</fontconfig>
"#;

    /// Like `48-spacing.conf`: spacing 100 (`mono`) prepends the generic
    /// family `monospace` (a constant fontconfig-parser does not know).
    const SPACING: &str = r#"<?xml version="1.0"?>
<fontconfig>
  <match target="pattern">
    <test qual="any" name="spacing" compare="eq"><int>100</int></test>
    <edit name="genericfamily" mode="prepend"><const>monospace</const></edit>
  </match>
</fontconfig>
"#;

    /// Like `49-sansserif.conf`: the first generic family adds its family
    /// (`qual="first"`), and names that are none of the three generics get
    /// `sans-serif` last.
    const SANS_SERIF: &str = r#"<?xml version="1.0"?>
<fontconfig>
  <match target="pattern">
    <test qual="first" name="genericfamily" compare="eq"><const>serif</const></test>
    <edit name="family" mode="append"><string>serif</string></edit>
  </match>
  <match target="pattern">
    <test qual="first" name="genericfamily" compare="eq"><const>sans-serif</const></test>
    <edit name="family" mode="append"><string>sans-serif</string></edit>
  </match>
  <match target="pattern">
    <test qual="first" name="genericfamily" compare="eq"><const>monospace</const></test>
    <edit name="family" mode="append"><string>monospace</string></edit>
  </match>
  <match target="pattern">
    <test qual="all" name="family" compare="not_eq"><string>sans-serif</string></test>
    <test qual="all" name="family" compare="not_eq"><string>serif</string></test>
    <test qual="all" name="family" compare="not_eq"><string>monospace</string></test>
    <edit name="family" mode="append_last"><string>sans-serif</string></edit>
  </match>
  <match target="font">
    <edit name="hintstyle" mode="assign"><const>hintslight</const></edit>
  </match>
</fontconfig>
"#;

    /// The rules of a fixture text read as a configuration file.
    fn rules_of(text: &str) -> Vec<crate::fc_match::FcRule> {
        let mut config = FcConfig::default();
        read_fontconfig_text(
            text,
            Path::new("/fixture/conf.d/fixture.conf"),
            &FcEnv::default(),
            &mut config,
            &mut HashSet::new(),
            0,
            true,
        )
        .expect("the fixture is read");
        config.rules
    }

    fn families(rules: &[crate::fc_match::FcRule], names: &[&str]) -> Vec<String> {
        let mut pattern = FcPattern::with_families(names.iter().map(|n| (*n).to_owned()));
        apply_rules(rules, &mut pattern);
        pattern.families()
    }

    #[test]
    fn fontconfig_parser_rejects_the_three_constructs() {
        // The reason for `crate::fc_match`: without it these files were
        // ignored as a whole.
        for text in [GUESS_FAMILY, SPACING, SANS_SERIF] {
            assert!(fontconfig_parser::parse_config_parts(text).is_err());
        }
    }

    #[test]
    fn the_three_constructs_are_read_as_rules() {
        // Four pattern rules; the comment holds none.
        assert_eq!(rules_of(GUESS_FAMILY).len(), 4);
        assert_eq!(rules_of(SPACING).len(), 1);
        // Four pattern rules; the font rule does not choose families.
        assert_eq!(rules_of(SANS_SERIF).len(), 4);
        // The other elements still reach fontconfig-parser.
        let mut config = FcConfig::default();
        read_fontconfig_text(
            &SANS_SERIF.replace(
                "</fontconfig>",
                "<dir>/fixture/fonts</dir><alias><family>X</family><prefer><family>Y</family></prefer></alias></fontconfig>",
            ),
            Path::new("/fixture/fonts.conf"),
            &FcEnv::default(),
            &mut config,
            &mut HashSet::new(),
            0,
            true,
        )
        .unwrap();
        assert_eq!(config.dirs, vec![PathBuf::from("/fixture/fonts")]);
        assert_eq!(config.aliases.len(), 1);
        assert_eq!(config.rules.len(), 4);
    }

    #[test]
    fn guessed_generic_families() {
        let mut rules = rules_of(GUESS_FAMILY);
        rules.extend(rules_of(SPACING));
        rules.extend(rules_of(SANS_SERIF));
        // "contains" is case-insensitive: Mono → monospace, and the
        // generic family monospace (3) adds the family monospace again.
        assert_eq!(
            families(&rules, &["Example Mono"]),
            ["Example Mono", "monospace", "monospace"]
        );
        // A sans family that is not mono.
        assert_eq!(
            families(&rules, &["Example Sans"]),
            ["Example Sans", "sans-serif", "sans-serif"]
        );
        // Sans and mono: monospace only (the sans rule needs no "mono").
        assert_eq!(
            families(&rules, &["Example Sans Mono"]),
            ["Example Sans Mono", "monospace", "monospace"]
        );
        // Nothing to guess: sans-serif last (49's last rule).
        assert_eq!(families(&rules, &["Example"]), ["Example", "sans-serif"]);
        // The generic families themselves get no extra sans-serif.
        assert_eq!(
            families(&rules, &["serif"]),
            ["serif"],
            "no rule adds anything to serif"
        );
    }

    #[test]
    fn spacing_100_prepends_the_monospace_generic_family() {
        let mut rules = rules_of(SPACING);
        rules.extend(rules_of(SANS_SERIF));
        let mut pattern = FcPattern::with_families(["Example".to_owned()]);
        pattern.set("spacing", vec![crate::fc_match::FcValue::Int(100)]);
        apply_rules(&rules, &mut pattern);
        assert_eq!(
            pattern.get("genericfamily"),
            [crate::fc_match::FcValue::Int(3)]
        );
        // genericfamily monospace adds the family monospace; then the
        // name is a generic and sans-serif is not added.
        assert_eq!(pattern.families(), ["Example", "monospace"]);
        // Spacing 0 (proportional): nothing.
        let mut pattern = FcPattern::with_families(["Example".to_owned()]);
        pattern.set("spacing", vec![crate::fc_match::FcValue::Int(0)]);
        apply_rules(&rules, &mut pattern);
        assert!(pattern.get("genericfamily").is_empty());
        assert_eq!(pattern.families(), ["Example", "sans-serif"]);
    }

    #[test]
    fn qual_first_tests_only_the_first_value() {
        use crate::fc_match::FcValue;
        let rules = rules_of(SANS_SERIF);
        // genericfamily [sans-serif, monospace]: only sans-serif is first.
        let mut pattern = FcPattern::with_families(["Example".to_owned()]);
        pattern.set("genericfamily", vec![FcValue::Int(2), FcValue::Int(3)]);
        apply_rules(&rules, &mut pattern);
        assert_eq!(pattern.families(), ["Example", "sans-serif"]);
        // [monospace, sans-serif]: monospace.
        let mut pattern = FcPattern::with_families(["Example".to_owned()]);
        pattern.set("genericfamily", vec![FcValue::Int(3), FcValue::Int(2)]);
        apply_rules(&rules, &mut pattern);
        assert_eq!(pattern.families(), ["Example", "monospace"]);
    }

    #[test]
    fn xsi_nil_is_an_empty_value() {
        use crate::fc_match::FcValue;
        let rules = rules_of(GUESS_FAMILY);
        // No generic family yet: the "all values contain nil" test holds
        // (there are none), and monospace (3) is added.
        let mut pattern = FcPattern::with_families(["Example Mono".to_owned()]);
        apply_rules(&rules, &mut pattern);
        assert_eq!(pattern.get("genericfamily"), [FcValue::Int(3)]);
        // A generic family already set: no value equals nil, nothing added.
        let mut pattern = FcPattern::with_families(["Example Mono".to_owned()]);
        pattern.set("genericfamily", vec![FcValue::Int(1)]);
        apply_rules(&rules, &mut pattern);
        assert_eq!(pattern.get("genericfamily"), [FcValue::Int(1)]);
    }

    #[test]
    fn rules_from_the_configuration_choose_the_face() {
        let mut db = FontDb::new();
        let sans = db.push_synthetic(synthetic("Fixture Sans", 400, 100, Style::Normal));
        let mono = db.push_synthetic(synthetic("Fixture Mono", 400, 100, Style::Normal));
        db.set_alias(Family::SansSerif, vec!["Fixture Sans".into()]);
        db.set_alias(Family::Monospace, vec!["Fixture Mono".into()]);
        let q = |name: &str| FontQuery {
            families: vec![Family::Name(name.into())],
            ..FontQuery::default()
        };
        // Without rules an unknown family falls back to sans-serif.
        assert_eq!(db.query(&q("Missing Mono")), Some(sans));
        for text in [GUESS_FAMILY, SPACING, SANS_SERIF] {
            db.rules.extend(rules_of(text));
        }
        // With 48-guessfamily's rule the name says monospace.
        assert_eq!(db.query(&q("Missing Mono")), Some(mono));
        assert_eq!(db.query(&q("Missing Sans")), Some(sans));
        assert_eq!(db.query(&q("Missing")), Some(sans));
        let generic = FontQuery {
            families: vec![Family::Monospace],
            ..FontQuery::default()
        };
        assert_eq!(db.query(&generic), Some(mono));
    }

    /// The standard `conf.d` files the fixtures imitate, where installed:
    /// every pattern `<match>` they hold is read as a rule (none is
    /// skipped as unsupported). Read-only, no home directory; the count is
    /// taken from the file's text, so it holds for any version of the
    /// files.
    #[test]
    fn the_installed_standard_files_are_read_whole() {
        for name in [
            "48-guessfamily.conf",
            "48-spacing.conf",
            "49-sansserif.conf",
        ] {
            let Ok(text) = std::fs::read_to_string(Path::new("/etc/fonts/conf.d").join(name))
            else {
                continue;
            };
            let without_comments = {
                let mut text = text.clone();
                while let Some(start) = text.find("<!--") {
                    let end = text[start..]
                        .find("-->")
                        .map_or(text.len(), |e| start + e + 3);
                    text.replace_range(start..end, "");
                }
                text
            };
            let pattern_matches = without_comments
                .split("<match")
                .skip(1)
                .filter(|rest| {
                    let tag = rest.split('>').next().unwrap_or_default();
                    !tag.contains("target=\"font\"") && !tag.contains("target=\"scan\"")
                })
                .count();
            assert!(pattern_matches > 0, "{name} has no <match>");
            assert_eq!(rules_of(&text).len(), pattern_matches, "{name}");
        }
    }

    /// A read-only smoke test of the system's configuration (skipped when
    /// there is none; no home directory, so nothing of a user is read):
    /// its files load, and when the standard `conf.d` files with the
    /// constructs fontconfig-parser rejects are installed, their rules are
    /// among the rules read.
    #[test]
    fn system_configuration_smoke() {
        let file = Path::new("/etc/fonts/fonts.conf");
        if !file.is_file() {
            return;
        }
        let config = read_fontconfig(file, &FcEnv::default()).expect("the system configuration");
        if Path::new("/etc/fonts/conf.d/49-sansserif.conf").is_file() {
            assert!(!config.rules.is_empty());
        }
    }
}
