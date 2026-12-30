//! Which files one generation evaluates: discovery, module order, ranks and
//! file checks (spec 1.2, 1.4, 1.6, 2.1, 9.2). HyperTK, no upstream
//! counterpart.
//!
//! Layers, weakest first, each its main file followed by its module
//! directory, whose modules are evaluated from the last name to the first
//! (bytewise), so a layer's modules win over its main file and, inside the
//! directory, the earlier name wins (`00-x.lua` beats `99-z.lua`):
//! 1. the packaged defaults: `$DEFAULTS/<file>`, `$DEFAULTS/<file>.d/`;
//! 2. the mode overlay, only in a HyperDE session:
//!    `$DEFAULTS/hyperde/<file>`, `$DEFAULTS/hyperde/<file>.d/`;
//! 3. the user's main file and modules `<main>.d/` (skipped in safe mode),
//!    where `<main>` is `$CFG/<file>` or an explicit override `FILE`
//!    (then the modules are in `FILE.d`).
//!
//! The priority, highest first, is therefore: the runtime layer, the user's
//! modules, the user's main file, the overlay's modules, the overlay's main
//! file, the defaults' modules, the defaults' main file, the built-ins. A
//! file sees (and may read) only what the files of a lower rank set before
//! it.
//!
//! Every file gets its own rank: 1, 2, 3, ... in evaluation order, between
//! the built-ins ([`Rank::BUILTIN`]) and the runtime layer
//! ([`Rank::RUNTIME`]).
//!
//! A module is an entry of a module directory that, after following
//! symlinks, is a regular file, whose name ends in `.lua`, does not start
//! with `.` and does not end in `~`. There is no recursion (sub-directories
//! hold helpers, conventionally `lib/`). A dangling symlink with a module
//! name is reported in [`Plan::errors`] and not evaluated.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::paths::{Locations, Program, SessionMode};
use crate::report::ConfigError;

/// The kind of layer a value comes from, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum LayerKind {
    /// The catalogue's built-in defaults.
    Builtin,
    /// The packaged defaults.
    Defaults,
    /// The packaged mode overlay (HyperDE sessions).
    ModeDefaults,
    /// The user main file (below the user's modules).
    Main,
    /// A user module in `<file>.d/` (above the user main file).
    Module,
    /// Values set at run time (HyperWM).
    Runtime,
}

/// Higher rank wins. Builtin = Rank(0); Runtime = Rank(u32::MAX).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank(pub u32);

impl Rank {
    /// The built-ins' rank.
    pub const BUILTIN: Rank = Rank(0);
    /// The runtime layer's rank.
    pub const RUNTIME: Rank = Rank(u32::MAX);
}

/// The result of the file checks (spec 9.2).
#[derive(Clone, Debug, PartialEq)]
pub enum FileCheck {
    /// The file may be evaluated.
    Ok,
    /// The file may be evaluated, with a warning.
    Warning(String),
    /// The file is not evaluated.
    Refused(String),
}

/// One file of a plan.
#[derive(Clone, Debug)]
pub struct PlannedFile {
    /// As discovered.
    pub path: PathBuf,
    /// Symlinks resolved.
    pub real_path: PathBuf,
    /// The layer kind.
    pub kind: LayerKind,
    /// The file's rank.
    pub rank: Rank,
    /// The file checks' result.
    pub check: FileCheck,
}

/// Which files one generation evaluates, in evaluation order (ascending rank). Send + Sync.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The program.
    pub program: Program,
    /// The locations the plan was built from.
    pub locations: Locations,
    /// An explicit main file (`--config FILE`, `$HYPER_SHELL_CONFIG`), absolute.
    pub main_override: Option<PathBuf>,
    /// The files, in evaluation order.
    pub files: Vec<PlannedFile>,
    errors: Vec<ConfigError>,
    /// Main files of every layer of every program (as given and resolved).
    entry_files: Vec<PathBuf>,
    /// Module directories of every layer of every program (as given and resolved).
    module_dirs: Vec<PathBuf>,
}

/// One layer's main file and module directory.
struct LayerPaths {
    kind: LayerKind,
    main: PathBuf,
    module_dir: PathBuf,
}

/// `FILE.d` for a main file `FILE`.
fn module_dir_of(main: &Path) -> PathBuf {
    let mut name = OsString::from(main.as_os_str());
    name.push(".d");
    PathBuf::from(name)
}

/// The layers of `program`, weakest first; with `all`, the user layer is
/// included even in safe mode.
fn layers(
    program: Program,
    loc: &Locations,
    main_override: Option<&Path>,
    all: bool,
) -> Vec<LayerPaths> {
    let mut out = Vec::with_capacity(3);
    let base = loc.defaults_dir.join(program.file_name());
    out.push(LayerPaths {
        kind: LayerKind::Defaults,
        module_dir: module_dir_of(&base),
        main: base,
    });
    if loc.mode == SessionMode::HyperDe || all {
        let overlay = loc.defaults_dir.join("hyperde").join(program.file_name());
        out.push(LayerPaths {
            kind: LayerKind::ModeDefaults,
            module_dir: module_dir_of(&overlay),
            main: overlay,
        });
    }
    if !loc.safe_mode || all {
        let main = main_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| loc.main_file(program));
        out.push(LayerPaths {
            kind: LayerKind::Main,
            module_dir: module_dir_of(&main),
            main,
        });
    }
    out
}

impl Plan {
    /// Discovers the defaults, the mode overlay (when mode == HyperDe), the user .d and
    /// the main file (skipped in safe mode), and runs the file checks. Never fails;
    /// unreadable directories become errors().
    ///
    /// A relative `main_override` is made absolute against the current
    /// directory (without touching the file system).
    pub fn build(program: Program, loc: &Locations, main_override: Option<&Path>) -> Plan {
        let absolute_override: Option<PathBuf> = main_override
            .map(|path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
        let main_override = absolute_override.as_deref();
        let mut errors = Vec::new();
        let mut discovered: Vec<(PathBuf, LayerKind)> = Vec::new();
        for layer in layers(program, loc, main_override, false) {
            let module_kind = match layer.kind {
                LayerKind::Main => LayerKind::Module,
                kind => kind,
            };
            // Evaluation order: weakest first, so the main file, then the
            // modules from the last name to the first.
            if let Some(main) = discover_main(&layer.main, &mut errors) {
                discovered.push((main, layer.kind));
            }
            let mut modules = discover_modules(&layer.module_dir, &mut errors);
            modules.reverse();
            discovered.extend(modules.into_iter().map(|path| (path, module_kind)));
        }

        let mut files = Vec::with_capacity(discovered.len());
        for (index, (path, kind)) in discovered.into_iter().enumerate() {
            let real_path = match fs::canonicalize(&path) {
                Ok(real) => real,
                Err(e) => {
                    errors.push(file_error(&path, format!("cannot resolve the path: {e}")));
                    path.clone()
                }
            };
            let check = check_file(&path, kind);
            match &check {
                FileCheck::Warning(message) => {
                    log::warn!("{}: {message}", path.display());
                }
                FileCheck::Refused(message) => {
                    log::warn!("{}: refused: {message}", path.display());
                }
                FileCheck::Ok => {}
            }
            files.push(PlannedFile {
                path,
                real_path,
                kind,
                rank: Rank(index as u32 + 1),
                check,
            });
        }

        let mut entry_files = Vec::new();
        let mut module_dirs = Vec::new();
        for other in Program::ALL {
            let over = if other == program {
                main_override
            } else {
                None
            };
            for layer in layers(other, loc, over, true) {
                push_with_real(&mut entry_files, &layer.main);
                push_with_real(&mut module_dirs, &layer.module_dir);
            }
            if other == program && main_override.is_some() {
                // The default user main file stays a planned entry too.
                let main = loc.main_file(other);
                push_with_real(&mut module_dirs, &module_dir_of(&main));
                push_with_real(&mut entry_files, &main);
            }
        }
        for file in &files {
            push_with_real(&mut entry_files, &file.path);
            push_with_real(&mut entry_files, &file.real_path);
        }

        Plan {
            program,
            locations: loc.clone(),
            main_override: absolute_override,
            files,
            errors,
            entry_files,
            module_dirs,
        }
    }

    /// Discovery errors: unreadable module directories, dangling symlinks,
    /// main files that are not regular files. Refused files are not listed
    /// here; their check says why.
    pub fn errors(&self) -> &[ConfigError] {
        &self.errors
    }

    /// The planned file with this path (as discovered or resolved).
    pub fn file(&self, path: &Path) -> Option<&PlannedFile> {
        self.files
            .iter()
            .find(|file| file.path == path)
            .or_else(|| self.files.iter().find(|file| file.real_path == path))
    }

    /// True for the top-level module files and main files of every layer (the searcher refuses them).
    ///
    /// Every program's layers count, the user layer included in safe mode,
    /// and so does every planned file's resolved path.
    pub fn is_planned_entry(&self, real_path: &Path) -> bool {
        if self.entry_files.iter().any(|entry| entry == real_path) {
            return true;
        }
        match real_path.parent() {
            Some(parent) => self.module_dirs.iter().any(|dir| dir == parent),
            None => false,
        }
    }

    /// `<main>.d/lib` of the layer the file belongs to.
    pub fn lib_dir(&self, file: &PlannedFile) -> PathBuf {
        let kind = match file.kind {
            LayerKind::Module => LayerKind::Main,
            kind => kind,
        };
        layers(
            self.program,
            &self.locations,
            self.main_override.as_deref(),
            true,
        )
        .into_iter()
        .find(|layer| layer.kind == kind)
        .map(|layer| layer.module_dir.join("lib"))
        .unwrap_or_else(|| module_dir_of(&self.user_main()).join("lib"))
    }

    /// The user main file, after the override.
    fn user_main(&self) -> PathBuf {
        self.main_override
            .clone()
            .unwrap_or_else(|| self.locations.main_file(self.program))
    }

    /// What the program's watcher follows (spec 3.5): the user main file and
    /// module directory, the helpers in `required` and the symlink targets
    /// of planned files and helpers, and the defaults' main files and module
    /// directories (the overlay's only in a HyperDE session).
    #[cfg(feature = "watch")]
    pub fn watch_set(&self, required: &[PathBuf]) -> crate::watch::WatchSet {
        let main = self.user_main();
        let module_dir = module_dir_of(&main);
        let mut extra_files: Vec<PathBuf> = Vec::new();
        let mut push = |path: PathBuf| {
            if !extra_files.contains(&path) {
                extra_files.push(path);
            }
        };
        for file in &self.files {
            if file.real_path != file.path {
                push(file.real_path.clone());
            }
        }
        for path in required {
            push(path.clone());
            if let Ok(real) = fs::canonicalize(path)
                && &real != path
            {
                push(real);
            }
        }
        let mut defaults = Vec::new();
        for layer in layers(self.program, &self.locations, None, false) {
            if matches!(layer.kind, LayerKind::Defaults | LayerKind::ModeDefaults) {
                defaults.push(layer.main);
                defaults.push(layer.module_dir);
            }
        }
        crate::watch::WatchSet {
            main,
            module_dir,
            extra_files,
            defaults,
        }
    }
}

fn push_with_real(list: &mut Vec<PathBuf>, path: &Path) {
    if !list.iter().any(|p| p == path) {
        list.push(path.to_path_buf());
    }
    if let Ok(real) = fs::canonicalize(path)
        && !list.contains(&real)
    {
        list.push(real);
    }
}

fn file_error(path: &Path, message: String) -> ConfigError {
    ConfigError {
        file: Some(path.to_path_buf()),
        line: None,
        message,
    }
}

/// True for a module name: ends in `.lua`, does not start with `.`, does
/// not end in `~`.
fn is_module_name(name: &[u8]) -> bool {
    name.ends_with(b".lua") && !name.starts_with(b".") && !name.ends_with(b"~")
}

/// The modules of `dir`, sorted bytewise ascending. A missing directory has
/// none.
fn discover_modules(dir: &Path, errors: &mut Vec<ConfigError>) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            errors.push(file_error(
                dir,
                format!("cannot read the module directory: {e}"),
            ));
            return Vec::new();
        }
    };
    let mut names: Vec<OsString> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                errors.push(file_error(
                    dir,
                    format!("cannot read the module directory: {e}"),
                ));
                continue;
            }
        };
        let name = entry.file_name();
        if !is_module_name(name.as_bytes()) {
            continue;
        }
        let path = entry.path();
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => names.push(name),
            Ok(_) => log::debug!("{}: not a regular file, not a module", path.display()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                errors.push(file_error(
                    &path,
                    "dangling symlink, not evaluated".to_owned(),
                ));
            }
            Err(e) => errors.push(file_error(&path, format!("cannot read the file: {e}"))),
        }
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    names.into_iter().map(|name| dir.join(name)).collect()
}

/// The main file at `path` when it exists as a regular file.
fn discover_main(path: &Path, errors: &mut Vec<ConfigError>) -> Option<PathBuf> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(path.to_path_buf()),
        Ok(_) => {
            errors.push(file_error(
                path,
                "not a regular file, not evaluated".to_owned(),
            ));
            None
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok() {
                errors.push(file_error(
                    path,
                    "dangling symlink, not evaluated".to_owned(),
                ));
            }
            None
        }
        Err(e) => {
            errors.push(file_error(path, format!("cannot read the file: {e}")));
            None
        }
    }
}

/// One directory the checks look at.
struct DirFacts {
    path: PathBuf,
    owner: u32,
    mode: u32,
}

/// What the checks look at, gathered from the file system.
struct Facts {
    owner: u32,
    group: u32,
    mode: u32,
    /// The containing directories (of the path and of its target), and the
    /// parents of module directories (`$CFG`, `$DEFAULTS`).
    dirs: Vec<DirFacts>,
}

/// The directories whose owner and mode decide whether `path` can be
/// replaced by someone else: its parent, and when that is a module
/// directory (`<file>.d`), the parent of that too; the same for the
/// resolved path.
fn guarding_dirs(path: &Path) -> Vec<PathBuf> {
    fn push(dirs: &mut Vec<PathBuf>, dir: &Path) {
        if !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_path_buf());
        }
    }
    let mut dirs = Vec::new();
    let mut candidates = vec![path.to_path_buf()];
    if let Ok(real) = fs::canonicalize(path) {
        candidates.push(real);
    }
    for candidate in candidates {
        let Some(parent) = candidate.parent() else {
            continue;
        };
        push(&mut dirs, parent);
        if parent.as_os_str().as_bytes().ends_with(b".d")
            && let Some(grandparent) = parent.parent()
        {
            push(&mut dirs, grandparent);
        }
    }
    dirs
}

/// Owner (user or root), other-writable, and directory checks (spec 9.2).
///
/// A file is refused when its owner is neither the user nor root, when
/// others can write it, or when it lives in a directory that someone else
/// could change: a directory owned by neither the user nor root, or one
/// that others can write without the sticky bit. The directories are the
/// file's own (of the path as given and of its symlink target) and, for a
/// module, the one holding its module directory (`$CFG`, `$DEFAULTS`). A
/// group-writable user file is accepted silently when the group is the
/// user's primary group without other members (members from `/etc/group`,
/// and users whose primary group it is from `/etc/passwd`), and with a
/// warning otherwise. Defaults are not subject to the group rule.
pub fn check_file(path: &Path, kind: LayerKind) -> FileCheck {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) => return FileCheck::Refused(format!("cannot read the file's metadata: {e}")),
    };
    let mut dirs = Vec::new();
    for dir in guarding_dirs(path) {
        let lookup = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &dir
        };
        match fs::metadata(lookup) {
            Ok(meta) => dirs.push(DirFacts {
                owner: meta.uid(),
                mode: meta.mode(),
                path: dir,
            }),
            Err(e) => {
                return FileCheck::Refused(format!(
                    "cannot read the metadata of {}: {e}",
                    dir.display()
                ));
            }
        }
    }
    let facts = Facts {
        owner: meta.uid(),
        group: meta.gid(),
        mode: meta.mode(),
        dirs,
    };
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    judge(&facts, kind, uid, |file_gid| {
        let group = fs::read_to_string("/etc/group").unwrap_or_default();
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        is_private_group(file_gid, uid, gid, &group, &passwd)
    })
}

/// The decision of [`check_file`] over gathered facts.
fn judge(
    facts: &Facts,
    kind: LayerKind,
    uid: u32,
    private_group: impl FnOnce(u32) -> bool,
) -> FileCheck {
    if facts.owner != uid && facts.owner != 0 {
        return FileCheck::Refused(format!(
            "owned by uid {}, which is neither the user nor root",
            facts.owner
        ));
    }
    if facts.mode & 0o002 != 0 {
        return FileCheck::Refused(format!(
            "writable by others (mode {:04o})",
            facts.mode & 0o7777
        ));
    }
    for dir in &facts.dirs {
        if dir.owner != uid && dir.owner != 0 {
            return FileCheck::Refused(format!(
                "in {}, which is owned by uid {}, neither the user nor root",
                dir.path.display(),
                dir.owner
            ));
        }
        if dir.mode & 0o002 != 0 && dir.mode & 0o1000 == 0 {
            return FileCheck::Refused(format!(
                "in {}, which others can write without the sticky bit",
                dir.path.display()
            ));
        }
    }
    let defaults = matches!(kind, LayerKind::Defaults | LayerKind::ModeDefaults);
    if !defaults && facts.mode & 0o020 != 0 && !private_group(facts.group) {
        return FileCheck::Warning(format!(
            "writable by group {}, which is not the user's private group",
            facts.group
        ));
    }
    FileCheck::Ok
}

/// True when `file_gid` is the user's primary group and has no other
/// members: no other user in `group_table` (the `/etc/group` format) and no
/// other user whose primary group it is in `passwd_table` (`/etc/passwd`).
fn is_private_group(
    file_gid: u32,
    uid: u32,
    primary_gid: u32,
    group_table: &str,
    passwd_table: &str,
) -> bool {
    if file_gid != primary_gid {
        return false;
    }
    let mut user_name: Option<&str> = None;
    for line in passwd_table.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 4 {
            continue;
        }
        let (Ok(line_uid), Ok(line_gid)) = (fields[2].parse::<u32>(), fields[3].parse::<u32>())
        else {
            continue;
        };
        if line_uid == uid {
            user_name = Some(fields[0]);
        } else if line_gid == file_gid {
            return false;
        }
    }
    for line in group_table.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 4 || fields[2].parse::<u32>() != Ok(file_gid) {
            continue;
        }
        let others = fields[3]
            .split(',')
            .map(str::trim)
            .filter(|member| !member.is_empty())
            .any(|member| Some(member) != user_name);
        if others {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\n\
                          alice:x:1000:1000::/nonexistent:/bin/sh\n\
                          bob:x:1001:100::/nonexistent:/bin/sh\n\
                          carol:x:1002:100::/nonexistent:/bin/sh\n";
    const GROUP: &str = "root:x:0:\n\
                         alice:x:1000:\n\
                         users:x:100:\n\
                         video:x:44:alice,bob\n\
                         team:x:1000:alice\n";

    #[test]
    fn private_group_accepted() {
        assert!(is_private_group(1000, 1000, 1000, GROUP, PASSWD));
    }

    #[test]
    fn listed_member_other_than_the_user_is_not_private() {
        let group = "alice:x:1000:alice,bob\n";
        assert!(!is_private_group(1000, 1000, 1000, group, PASSWD));
    }

    #[test]
    fn shared_primary_group_is_not_private() {
        // bob and carol share the primary group 100.
        assert!(!is_private_group(100, 1001, 100, GROUP, PASSWD));
    }

    #[test]
    fn other_group_is_not_private() {
        assert!(!is_private_group(44, 1000, 1000, GROUP, PASSWD));
    }

    #[test]
    fn module_names() {
        assert!(is_module_name(b"00-x.lua"));
        assert!(!is_module_name(b".hidden.lua"));
        assert!(!is_module_name(b"x.lua~"));
        assert!(!is_module_name(b"x.lu"));
        assert!(!is_module_name(b"x.txt"));
    }

    fn facts(owner: u32, mode: u32, dir_mode: u32) -> Facts {
        Facts {
            owner,
            group: 1000,
            mode,
            dirs: vec![DirFacts {
                path: PathBuf::from("/cfg"),
                owner: 1000,
                mode: dir_mode,
            }],
        }
    }

    #[test]
    fn directory_of_a_foreign_owner_refused() {
        let mut facts = facts(1000, 0o100644, 0o40755);
        facts.dirs.push(DirFacts {
            path: PathBuf::from("/shared"),
            owner: 1234,
            mode: 0o40755,
        });
        let check = judge(&facts, LayerKind::Module, 1000, |_| true);
        assert!(matches!(check, FileCheck::Refused(_)), "{check:?}");
        facts.dirs[1].owner = 0;
        let check = judge(&facts, LayerKind::Module, 1000, |_| true);
        assert_eq!(check, FileCheck::Ok);
    }

    #[test]
    fn guarding_dirs_include_the_parent_of_a_module_directory() {
        assert_eq!(
            guarding_dirs(Path::new("/nonexistent/cfg/hyperwm.lua.d/10-x.lua")),
            [
                PathBuf::from("/nonexistent/cfg/hyperwm.lua.d"),
                PathBuf::from("/nonexistent/cfg"),
            ]
        );
        assert_eq!(
            guarding_dirs(Path::new("/nonexistent/cfg/hyperwm.lua")),
            [PathBuf::from("/nonexistent/cfg")]
        );
    }

    #[test]
    fn foreign_owner_refused() {
        let check = judge(
            &facts(1234, 0o100644, 0o40755),
            LayerKind::Main,
            1000,
            |_| true,
        );
        assert!(matches!(check, FileCheck::Refused(_)), "{check:?}");
    }

    #[test]
    fn root_and_user_owners_accepted() {
        for owner in [0, 1000] {
            let check = judge(
                &facts(owner, 0o100644, 0o40755),
                LayerKind::Module,
                1000,
                |_| true,
            );
            assert_eq!(check, FileCheck::Ok);
        }
    }

    #[test]
    fn other_writable_refused() {
        let check = judge(
            &facts(1000, 0o100646, 0o40755),
            LayerKind::Main,
            1000,
            |_| true,
        );
        assert!(matches!(check, FileCheck::Refused(_)), "{check:?}");
    }

    #[test]
    fn open_directory_without_sticky_bit_refused() {
        let check = judge(
            &facts(1000, 0o100644, 0o40777),
            LayerKind::Main,
            1000,
            |_| true,
        );
        assert!(matches!(check, FileCheck::Refused(_)), "{check:?}");
        let check = judge(
            &facts(1000, 0o100644, 0o41777),
            LayerKind::Main,
            1000,
            |_| true,
        );
        assert_eq!(check, FileCheck::Ok);
    }

    #[test]
    fn group_writable_by_group_rule() {
        let check = judge(
            &facts(1000, 0o100664, 0o40755),
            LayerKind::Main,
            1000,
            |_| true,
        );
        assert_eq!(check, FileCheck::Ok);
        let check = judge(
            &facts(1000, 0o100664, 0o40755),
            LayerKind::Main,
            1000,
            |_| false,
        );
        assert!(matches!(check, FileCheck::Warning(_)), "{check:?}");
        // Defaults are not subject to the group rule.
        let check = judge(
            &facts(0, 0o100664, 0o40755),
            LayerKind::Defaults,
            1000,
            |_| false,
        );
        assert_eq!(check, FileCheck::Ok);
    }
}
