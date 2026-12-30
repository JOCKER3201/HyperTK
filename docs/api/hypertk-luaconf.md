# `hypertk-luaconf`: the frozen contract

**Frozen at the end of fleet 3 (2026-12-29).** This file, not the original
contract A, is the binding API of `hypertk-luaconf` for every later fleet:
it describes the delivered crate exactly. Version 0.0.1. Binding as
`docs/API.md` section 2 says; a change to anything here is a contract
change and needs the owner's approval. Where the delivered form differs from
the original contract A, the section says so under "Delivered differences",
and the section "Amendments to the original contract" at the end lists
every difference.

## Introduction

The desktop keeps its settings in three Lua files under one configuration
directory, `hyperwm.lua`, `hyper-shell.lua` and `hyperde.lua`, each with a
module directory `<file>.d/`. In every layer the main file is evaluated
before the layer's modules, so the modules win; inside a module directory the
earlier name in bytewise order wins (`00-x.lua` beats `99-z.lua`). The
priority, highest first: the runtime layer, the user's modules, the user's
main file, the packaged mode overlay's modules and main file, the packaged
defaults' modules and main file, then the built-ins of the program's
catalogue. Files are evaluated weakest first, so that Lua's "last write
wins" implements the rank, and a file sees (and may read) only what the files
of a lower rank set before it. Every file is
recorded on its own; a failing file is skipped, or keeps the plain part of
its last good record on reload.

`hypertk-luaconf` is the shared foundation: locations, plans, catalogues,
values, per-file staging and assembly, reports, and (with features) Lua
evaluation, the inotify watcher, atomic writes and the machine-written
state file. HyperWM evaluates `hyperwm.lua` with its own engine on top of
`plan`, `stage` and `lua`; the shell, the settings app and HyperDE evaluate
the data files with `data::evaluate`.

Features:
- `default = ["eval", "watch"]`.
- `eval`: mlua `=0.12.3` with `lua55` and `vendored`; never `send` or
  `async` (modules `lua`, `data`, `state`; `Value::from_lua`/`to_lua`).
- `watch`: the inotify watcher through rustix (module `watch`,
  `Plan::watch_set`).
- `serde`: `Serialize`/`Deserialize` for the report types, `Value`,
  `Program` and `LayerKind`.
- `gvariant`: `Value` to and from `hypertk_gvariant::Variant`.
- `edit`: `Value` to `hypertk_luaedit::Literal`.
- `core-loop`: the hypertk-core adapter (`watch::attach`).

hyperwm-config and hyperde-config use `default-features = false`
(catalogue, list specs and reports only). Without features the crate has
`paths`, `plan`, `value`, `catalogue`, `stage`, `report` and `write`.

Threading in short: `Locations`, `Plan`, `Catalogue`, `Generation`,
`Snapshot`, the report types, `SettingsLock`, `StateFile` and `Recorder`
are `Send + Sync`; `Watcher` is `Send` but not `Sync`; everything that
takes an `&mlua::Lua` is `!Send` (section A.11).

Module paths are part of the contract: `hypertk_luaconf::paths::Program`,
`hypertk_luaconf::stage::Origin`, `hypertk_luaconf::catalogue::Catalogue`,
`hypertk_luaconf::report::ConfigError`, and so on. Nothing is re-exported
at the crate root.

Licences: Lua 5.5.1, mlua 0.12.3 with mlua-sys 0.14.0, and lua-src 551.1.1
are MIT (NOTICE; LICENSES/MIT-lua.txt, MIT-mlua.txt, MIT-lua-src.txt).

## A.1 paths

```rust
/// Serialised as "hyperwm", "hyper-shell" and "hyperde".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum Program { HyperWm, HyperShell, HyperDe }
impl Program {
    /// "hyperwm.lua" | "hyper-shell.lua" | "hyperde.lua"
    pub const fn file_name(self) -> &'static str;
    /// "hyperwm.lua.d" | "hyper-shell.lua.d" | "hyperde.lua.d"
    pub const fn module_dir_name(self) -> &'static str;
    /// The API global: "hyperwm" | "hypershell" | "hyperde"
    pub const fn api_global(self) -> &'static str;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMode { HyperDe, Standalone }

/// Resolved directories and switches (spec 1.1, 1.6). Send + Sync.
#[derive(Clone, Debug)]
pub struct Locations {
    pub config_dir: PathBuf,          // $CFG
    pub config_dir_overridden: bool,  // HYPERDE_CONFIG_DIR was set
    pub state_dir: PathBuf,           // $STATE
    pub defaults_dir: PathBuf,        // $DEFAULTS
    pub runtime_dir: Option<PathBuf>, // $XDG_RUNTIME_DIR/HyperDE
    pub mode: SessionMode,            // HYPERDE_MODE (unset: Standalone)
    pub safe_mode: bool,              // HYPERDE_SAFE_MODE=1
}
impl Locations {
    pub fn from_env() -> Result<Locations, PathError>;
    pub fn from_vars(get: &dyn Fn(&str) -> Option<OsString>) -> Result<Locations, PathError>;
    /// true turns safe mode on; false keeps the environment's value.
    pub fn with_safe_mode(self, on: bool) -> Locations;
    pub fn main_file(&self, program: Program) -> PathBuf;      // $CFG/<file>
    pub fn state_file(&self, name: &str) -> PathBuf;           // $STATE/<name>.lua
    pub fn lock_path(&self) -> PathBuf;  // $XDG_RUNTIME_DIR/HyperDE/settings.lock, else $CFG/.settings.lock
    pub fn migration_dir(&self) -> PathBuf;                    // $STATE/migration
    pub fn migration_marker(&self, part: &str) -> PathBuf;     // $STATE/migration/<part>.done
}
// migration_dir and migration_marker stay in the frozen API, but no program calls them: there is no
// migration of older settings (HyperWM's docs/CONFIG.md section 12).

#[derive(Debug)]
pub enum PathError {
    NoHome,
    NotAbsolute { var: &'static str, value: OsString },
}
```

Rules:
- `$CFG`: `HYPERDE_CONFIG_DIR`, else `$XDG_CONFIG_HOME/HyperDE` (set,
  non-empty and absolute), else `$HOME/.config/HyperDE`.
- `$STATE`: `HYPERDE_STATE_DIR`, else `$XDG_STATE_HOME/HyperDE` (same rule),
  else `$HOME/.local/state/HyperDE`.
- `$DEFAULTS`: `HYPERDE_DEFAULTS_DIR`, else `<datadir>/HyperDE/defaults`,
  the datadir from the build-time variable `HYPERDE_DATADIR` (default
  `/usr/share`).
- `runtime_dir`: `$XDG_RUNTIME_DIR/HyperDE` when the variable is set,
  non-empty and absolute.
- `HYPERDE_MODE=hyperde` gives `HyperDe`; anything else `Standalone`.
  `HYPERDE_SAFE_MODE=1` turns safe mode on.
- A `HYPERDE_*_DIR` that is set but not absolute (the empty string
  included) is `NotAbsolute`, so that a rig never falls back to the real
  configuration. `HOME` is read only when a directory falls back to it:
  unset or empty is `NoHome`, relative is `NotAbsolute { var: "HOME" }`.

Delivered differences: `with_safe_mode(false)` keeps safe mode from the
environment (the flag can only turn it on); the serde names of `Program`
are the file stems instead of `rename_all = "snake_case"` (which gave
`hyper_wm`, against C.1's `hyperwm`).

## A.2 plan

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "snake_case"))]
pub enum LayerKind { Builtin, Defaults, ModeDefaults, Module, Main, Runtime }

/// Higher rank wins. Builtin = Rank(0); Runtime = Rank(u32::MAX).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank(pub u32);
impl Rank {
    pub const BUILTIN: Rank;   // Rank(0)
    pub const RUNTIME: Rank;   // Rank(u32::MAX)
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileCheck { Ok, Warning(String), Refused(String) }

#[derive(Clone, Debug)]
pub struct PlannedFile {
    pub path: PathBuf,       // as discovered
    pub real_path: PathBuf,  // symlinks resolved
    pub kind: LayerKind,
    pub rank: Rank,
    pub check: FileCheck,
}

/// Which files one generation evaluates, in evaluation order (ascending rank). Send + Sync.
#[derive(Clone, Debug)]
pub struct Plan {
    pub program: Program,
    pub locations: Locations,
    pub main_override: Option<PathBuf>,
    pub files: Vec<PlannedFile>,
    /* private: discovery errors, planned entry paths */
}
impl Plan {
    pub fn build(program: Program, loc: &Locations, main_override: Option<&Path>) -> Plan;
    pub fn errors(&self) -> &[ConfigError];
    pub fn file(&self, path: &Path) -> Option<&PlannedFile>;
    pub fn is_planned_entry(&self, real_path: &Path) -> bool;
    pub fn lib_dir(&self, file: &PlannedFile) -> PathBuf;
    #[cfg(feature = "watch")]
    pub fn watch_set(&self, required: &[PathBuf]) -> crate::watch::WatchSet;
}
pub fn check_file(path: &Path, kind: LayerKind) -> FileCheck;
```

Discovery, weakest first; each layer is its main file, then its module
directory from the last name to the first (bytewise), so the modules win over
the main file:
1. `Defaults`: `$DEFAULTS/<file>`, `$DEFAULTS/<file>.d/`;
2. `ModeDefaults`, only when `mode == HyperDe`: `$DEFAULTS/hyperde/<file>`,
   `$DEFAULTS/hyperde/<file>.d/`;
3. the user layer, skipped in safe mode: `<main>` (kind `Main`) and
   `<main>.d/` (kind `Module`), where `<main>` is `$CFG/<file>` or the explicit
   override `FILE` (modules in `FILE.d`). An override replaces only the user
   layer. A relative `FILE` is made absolute against the current directory
   (`Plan::main_override` is always absolute).

Ranks are 1, 2, 3, ... in that order. A module is an entry of a module
directory that, after following symlinks, is a regular file, whose name
ends in `.lua`, does not start with `.` and does not end in `~`; no
recursion. Missing directories and files are fine.

`errors()` lists discovery problems: unreadable module directories, dangling
symlinks with a module name (not evaluated), main files that are not
regular files, paths that cannot be resolved. Refused files stay in `files`
with `FileCheck::Refused`; they are not discovery errors (the generation
reports them). `file()` finds a planned file by its discovered or resolved
path.

`is_planned_entry(real_path)` is true for the main files and the top-level
files of the module directories of every layer of all three programs (the
user layer even in safe mode, the default user main file even with an
override, files that do not exist yet), and for every planned file's
resolved path (a module that is a symlink). Helpers in sub-directories are
not entries.

`lib_dir(file)` is `<main>.d/lib` of the file's layer:
`$DEFAULTS/<file>.d/lib`, `$DEFAULTS/hyperde/<file>.d/lib`, or the user
layer's (`FILE.d/lib` with an override).

`watch_set(required)`: `main` and `module_dir` are the user layer's (after
the override); `extra_files` are the resolved targets of planned files that
are symlinks, then each required helper and its resolved target when that
differs; `defaults` are the base defaults' main file and module directory,
then the overlay's when `mode == HyperDe`.

Delivered differences: `Rank::BUILTIN` and `Rank::RUNTIME` are added
constants. `Plan` has private fields (discovery errors and the planned
entry paths), so it is made only with `Plan::build`. A relative override is
made absolute (std::path::absolute, no file system access), so every path
in a plan is absolute. `check_file` also checks the directory that holds a
module directory, and refuses directories owned by someone else.

`check_file` (spec 9.2) refuses a file whose owner is neither the user nor
root, a file others can write, and a file in a directory that someone else
could change: a directory owned by neither the user nor root, or one that
others can write without the sticky bit. The directories are the file's
own (of the path as given and of its resolved target) and, when that is a
module directory (a name ending in `.d`), the directory holding it
(`$CFG`, `$DEFAULTS`, `$DEFAULTS/hyperde`, the override's directory), so
that the checks cover `$CFG` and the `.d` directories as spec 9.2 says. A
group-writable user file is accepted silently when
its group is the user's primary group without other members: no member in
`/etc/group` other than the user, and no other user in `/etc/passwd` with
that primary group; otherwise it gets `Warning`. Defaults (`Defaults`,
`ModeDefaults`) are not subject to the group rule. The user's uid and gid
come from `rustix::process`.

## A.3 value and key paths

```rust
/// A key path as segments: ["notifications", "apps", "org.example.App", "enable"].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyPath(pub Vec<String>);
impl KeyPath {
    /// Splits on '.' and ':' (no map keys); empty segments are dropped.
    pub fn parse_dotted(s: &str) -> KeyPath;
}
// Display: a.b["org.example.App"].c (identifier segments with dots, every
// other segment quoted in brackets with \ and " escaped)

/// A value as Lua code wrote it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Nil, Bool(bool), Int(i64), Float(f64), Str(String),
    List(Vec<Value>), Map(BTreeMap<String, Value>),
    /// A Lua function (HyperWM callback id); never plain, serialised as null.
    Function(u64),
}
impl Value {
    /// No Function anywhere inside.
    pub fn is_plain(&self) -> bool;
}
#[cfg(feature = "eval")]
impl Value {
    pub fn from_lua(v: &mlua::Value) -> Result<Value, ValueError>;
    pub fn to_lua(&self, lua: &mlua::Lua) -> mlua::Result<mlua::Value>;
}
#[derive(Debug)]
pub struct ValueError { pub message: String }
```

`from_lua`: a table whose keys are exactly `1..=n` becomes `List`; a table
whose keys are all strings becomes `Map`; an empty table becomes an empty
`Map` (`Catalogue::check` accepts it as an empty list where the type is a
list). Mixed keys, other key types, holes, non-UTF-8 strings and keys,
tables nested deeper than 64 levels (or cyclic), values of more than 2^20
items (a sub-table reached through several fields counts every time, so
shared sub-tables cannot make the conversion exponential), userdata,
threads and functions are errors. A Lua function never becomes `Value::Function` here:
the callback id belongs to the program that keeps the function (HyperWM
maps its callbacks itself). The table is read raw (no metamethods).
`to_lua`: `List` becomes a sequence, `Map` a table with string keys;
`Function` is an error.

With feature `serde`, `Value` serialises untagged: `Nil` and `Function` as
null, integers as integers, floats as floats (serde_json prints a
fraction); null deserialises as `Nil`, integers above `i64::MAX` as
`Float`.

Conversions to other crates' value types (files src/convert/gvariant.rs
and src/convert/edit.rs):

```rust
#[cfg(feature = "gvariant")]
impl Value {
    pub fn to_variant(&self, ty: &ValueType) -> Result<hypertk_gvariant::Variant, ValueError>;
    pub fn from_variant(v: &hypertk_gvariant::Variant, ty: &ValueType) -> Result<Value, ValueError>;
}
#[cfg(feature = "edit")]
impl Value {
    /// Floats print with a fraction; integers in decimal.
    pub fn to_literal(&self, ty: &ValueType) -> Result<hypertk_luaedit::Literal, ValueError>;
}
```

Every conversion first checks the value against `ty` as
`Catalogue::check` does (range, choices, normalisation: an integral number
for a `Double` key becomes a float), so an invalid value is an error, not a
silently converted one.

GVariant types (`to_variant`; `from_variant` reads them back):

| ValueType | GVariant |
|---|---|
| `Bool` | `b` |
| `Int { min, max }` | `i` (int32) when `min..=max` fits in 32 bits, else `x` (int64) |
| `Double` | `d` |
| `Str`, `Enum` | `s` |
| `Array(t)` | `a<t>` |
| `Tuple(ts)` | `(<ts>)` |
| `Struct(fields)` | `a{sv}` (fields are optional), in the type's field order |
| `Map(t)` | `a{s<t>}` |
| `Any` | inside a container `v`; at the top the value's natural type |

The natural type of an `Any` value is `b`, `x`, `d`, `s`, `av` for a list
and `a{sv}` for a map; `Nil` and `Function` have no GVariant form.
`from_variant` is lenient about the representation and strict about the
value: it looks through `v` boxes and `just` maybes; an `Int` key accepts
any integer type whose value fits (a `t` above `i64::MAX` is an error); a
`Double` key also accepts integers; a string key accepts `s`, `o` and `g`;
a `Tuple` key accepts a tuple or an array of the right length; a `Struct`
key accepts a dictionary with string keys or a tuple with one item per
field (unknown fields are errors); for `Any`, a dictionary with string keys
becomes `Map`, other arrays and tuples `List`, `nothing` `Nil`. The result
passes the key's type check. Nesting is limited to 64 levels.

`to_literal`: `List` becomes `Literal::Array`, `Map` `Literal::Table` (a
`Struct` in the type's field order, other maps in key order; nil fields are
left out); integers print in decimal and floats with a fraction (the
editor's rendering). `Function` anywhere, and `Nil` inside a list (a hole),
are errors.

Delivered differences: `parse_dotted` drops empty segments. `from_lua`
refuses more than mixed keys (the list above, functions included), and an
empty table becomes an empty `Map`. Deserialisation turns null into `Nil`
and an integer above `i64::MAX` into `Float`. `ValueError` and
`CatalogueError` implement `Display` and `Error` (the contract's general
rule); they have no public constructor.

## A.4 catalogue

```rust
#[derive(Clone, Debug, PartialEq)]
pub enum ValueType {
    Bool,
    Int { min: i64, max: i64 },
    Double { min: f64, max: f64 },
    Str,
    Enum(Vec<String>),
    Array(Box<ValueType>),
    Tuple(Vec<ValueType>),
    Struct(Vec<(String, ValueType)>),
    /// Dynamic string keys (notifications.apps).
    Map(Box<ValueType>),
    /// Checked by the program's own parser (HyperWM colours, gradients, gaps).
    Any,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Apply { Live, NextLogin }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Storage { Setting, State }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Strictness { Strict, Lenient }

#[derive(Clone, Debug)]
pub struct KeyDesc {
    /// Map positions written as "*": notifications.apps.*.enable
    pub path: KeyPath,
    pub ty: ValueType,
    pub default: Value,
    pub summary: String,
    pub description: String,
    pub apply: Apply,
    pub storage: Storage,
    pub legacy_id: Option<String>,
    pub secret: bool,
    pub bridge: Option<String>,
}

/// Send + Sync; usually held as Arc<Catalogue>.
#[derive(Clone, Debug)]
pub struct Catalogue { /* private */ }
impl Catalogue {
    pub fn new(keys: Vec<KeyDesc>, strictness: Strictness) -> Result<Catalogue, CatalogueError>;
    pub fn get(&self, path: &KeyPath) -> Option<&KeyDesc>;
    pub fn by_legacy_id(&self, id: &str) -> Option<&KeyDesc>;
    pub fn is_leaf(&self, path: &KeyPath) -> bool;
    pub fn check(&self, path: &KeyPath, v: &Value) -> Result<Value, String>;
    pub fn keys(&self) -> impl Iterator<Item = &KeyDesc>;
    pub fn strictness(&self) -> Strictness;
}
#[derive(Debug)]
pub struct CatalogueError { pub message: String }
```

- `new` refuses an empty path, duplicate paths, duplicate legacy ids, a key
  that is also a section of other keys (`idle` and `idle.dim_ac`), and a
  default that does not pass its own type; defaults are stored normalised
  (a `Double` default written `1` becomes `1.0`). `Nil` passes only `Any`.
- `get` finds the exact key first, else the matching key with `"*"`
  segments that has the most literal segments.
- `is_leaf` is true unless the path is a proper prefix of a key (a section;
  the empty path is a section of a non-empty catalogue). Unknown paths are
  leaves, so that an unknown key is reported where it starts; a
  `Map`-typed key is one value.
- `check` returns the normalised value, or the message
  `unknown config key 'a.b'` / `error setting 'a.b': <reason>` (the
  evaluator prefixes `file:line: `). `Int` accepts a float with an integral
  value; `Double` accepts an integer and returns a float; ranges are
  inclusive (NaN fails); `Enum` lists the choices; `Array`, `Tuple`,
  `Struct` and `Map` recurse (`item N: ...`, `<field>: ...`); an empty table
  is an empty `Array`/`Tuple`, an empty list an empty `Struct`/`Map`;
  `Struct` accepts a subset of its fields and refuses unknown ones; `Any`
  accepts everything as is (`Nil` and `Function` included); other types
  refuse `Function`.
- `keys` iterates in catalogue order. Strictness is for the evaluator
  (`Lenient` ignores unknown keys); `check` always reports them.

Delivered differences: `Catalogue` derives `Clone` and `Debug` (A.7's
`Snapshot` derives `Debug` over an `Arc<Catalogue>`). `new` refuses more
than the original contract named: an empty path, duplicate legacy ids, and
a key that is also a section of other keys.

## A.5 stage (records, settle, assembly)

```rust
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    /// The planned path for a file's own code, the helper's real path for helper writes.
    pub file: Arc<Path>,
    /// The line Lua records for the call: where the call's argument starts.
    pub line: Option<u32>,
    pub kind: LayerKind,
    pub rank: Rank,
    /// Global order within the generation.
    pub seq: u64,
}

/// Canonical, normalised identity fields of a list entry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity(pub BTreeMap<String, String>);

#[derive(Clone, Debug)]
pub struct Write { pub key: KeyPath, pub value: Value, pub origin: Origin }

#[derive(Clone, Debug)]
pub struct Entry {
    pub list: String,
    pub fields: Vec<(String, Value)>,
    pub identity: Option<Identity>,
    pub origin: Origin,
}
impl Entry {
    pub fn has_callback(&self) -> bool;
}

#[derive(Clone, Debug)]
pub enum ListOp {
    Remove { list: String, identity: Identity, origin: Origin },
    Reset { list: String, origin: Origin },
}

#[derive(Clone, Copy, Debug)] pub enum ListOrder { LastWins, FirstMatch }
#[derive(Clone, Copy, Debug)] pub enum Combine { Replace, MergeFields }
#[derive(Clone, Copy, Debug)] pub enum InFile { Keep, Replace, MergeFields, Error }

#[derive(Clone, Debug)]
pub struct ListSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub order: ListOrder,
    pub across: Combine,
    pub in_file: InFile,
    pub identity_fields: &'static [&'static str],
    /// Ok(None) = no identity (accumulates).
    pub identity: fn(&[(String, Value)]) -> Result<Option<Identity>, String>,
    /// Parses a remove() argument table.
    pub parse_identity: fn(&Value) -> Result<Identity, String>,
}

#[derive(Clone, Debug)]
pub struct FileRecord {
    pub file: PlannedFile,
    pub writes: Vec<Write>,
    pub entries: Vec<Entry>,
    pub ops: Vec<ListOp>,
    pub required: Vec<PathBuf>,
    pub callbacks: u32,
}
impl FileRecord {
    /// Without Function values, callbacks = 0.
    pub fn plain_part(&self) -> FileRecord;
}

#[derive(Clone, Debug)]
pub enum FileStatus {
    Ok,
    ReusedLastGood { error: ConfigError, dropped_callbacks: u32 },
    Skipped { error: ConfigError },
    Refused { error: ConfigError },
}

/// Collects one generation's writes per file. Send + Sync; holds no Lua values.
pub struct Recorder { /* private */ }
impl Recorder {
    /// `previous`: the generation this one replaces (None at startup).
    pub fn new(plan: &Plan, lists: &[ListSpec], previous: Option<&Generation>) -> Recorder;
    pub fn begin_file(&mut self, file: &PlannedFile);
    pub fn origin(&mut self, file: &Path, line: Option<u32>) -> Origin;
    pub fn write(&mut self, key: KeyPath, value: Value, origin: Origin);
    pub fn entry(&mut self, list: &str, fields: Vec<(String, Value)>, origin: Origin) -> Result<(), String>;
    pub fn remove(&mut self, list: &str, identity: &Value, origin: Origin) -> Result<(), String>;
    pub fn reset_list(&mut self, list: &str, origin: Origin) -> Result<(), String>;
    pub fn required(&mut self, path: PathBuf);
    pub fn callback_registered(&mut self);
    pub fn staged(&self, key: &KeyPath) -> Option<&Value>;
    pub fn end_file_ok(&mut self);
    pub fn end_file_failed(&mut self, error: ConfigError);
    pub fn finish(self) -> Generation;
}

#[derive(Clone, Debug)]
pub struct Resolved { pub value: Value, pub origin: Origin, pub chain: Vec<(Value, Origin)> }
#[derive(Clone, Debug)]
pub struct Assembled { pub entry: Entry, pub merged_from: Vec<Origin> }

/// One settled generation. Send + Sync.
#[derive(Clone, Debug)]
pub struct Generation {
    pub id: u64,
    pub program: Program,
    pub files: Vec<(PlannedFile, FileStatus)>,
    pub records: Vec<FileRecord>,
    /// Helpers that files which failed in this generation required before they failed.
    pub failed_required: Vec<PathBuf>,
    pub errors: Vec<ConfigError>,
}
impl Generation {
    pub fn resolve(&self, key: &KeyPath) -> Option<Resolved>;
    pub fn scalars(&self) -> BTreeMap<KeyPath, Resolved>;
    pub fn assemble(&self, spec: &ListSpec) -> Vec<Assembled>;
    pub fn record(&self, file: &Path) -> Option<&FileRecord>;
    pub fn changed_keys(&self, previous: &Generation) -> BTreeSet<KeyPath>;
    pub fn changed_lists(&self, previous: &Generation, specs: &[ListSpec]) -> BTreeSet<String>;
    pub fn required_paths(&self) -> Vec<PathBuf>;
}
```

Recorder:
- `new(plan, lists, previous)` keeps, from `previous`, the plain records
  of the files that settled `Ok` or `ReusedLastGood` there: a file of the
  same discovered path that fails or is refused in this generation reuses
  one (spec 3.1).
- `begin_file` starts the record of a top-level file; an unfinished
  previous file counts as failed ("the evaluation of the file did not
  finish"). The records that refused files of lower ranks reuse become
  visible to `staged` (an evaluator never begins a refused file).
- `origin` hands out the next generation-wide `seq` with the current
  top-level file's kind and rank; `file` is the path the caller names (the
  helper file for helper writes). Outside a file the origin has kind
  `Runtime` and `Rank::RUNTIME`.
- `write`, `required` and `callback_registered` outside a file are ignored
  with a logged error; `entry`, `remove` and `reset_list` return an error.
- `entry` finds the spec by name or alias (the entry stores the canonical
  name), computes the identity with the spec, and refuses a duplicate in
  the same file of a list whose in-file rule is `InFile::Error` (an earlier
  entry of the same identity that the file's own `remove`/`reset_list` has
  not dropped). Errors: `unknown list 'x'`, the spec's identity message,
  `duplicate <list> entry { name = "x" }`.
- `remove` parses the identity with the spec; an unknown list, a parse
  error, an empty identity and a field outside `identity_fields` are
  errors (`<list>: unknown identity field 'x'`), and nothing is recorded.
  `reset_list` errors only on an unknown list.
- `staged` returns the current file's latest write of the key, else the
  value of the strongest (highest-rank) file that succeeded so far or
  whose reused record applies; `None` means the built-in. A failed file's
  own writes are never visible; the record it reuses is visible from its
  turn on, at its rank, so the files above it read the values that will
  apply (a module that adds 2 to a failing main file's gap adds it to the
  main file's last good gap).
- `end_file_failed` discards the current file's record; the helpers it
  required before failing go to `Generation::failed_required`, and the
  record it reuses, if any, becomes visible to `staged`.
- `finish` settles every planned file in plan order: `Ok` with its record;
  a failed file, a planned file that was never begun ("the file was not
  evaluated") and a refused file reuse the previous record of the same
  discovered path (`ReusedLastGood`) when `new` kept one; otherwise a
  failed or never begun file is `Skipped` and a refused one `Refused`.
  A reused record is the previous record's plain part, moved to
  the current rank and kind, with fresh seqs after every seq handed out in
  this generation (in the record's own order), so seqs stay unique within
  a generation; `dropped_callbacks` is the previous record's
  handlers and timers plus its entries and writes with a function, or the
  previous status's count when it was already reused. Files begun outside
  the plan are appended with their outcome. `errors` are the plan's errors,
  then one per file that did not settle `Ok`, in plan order (refused:
  `refused: <reason>`; reused: the message plus `; last good settings
  kept, N Lua callbacks inactive until fixed`). The id is the previous id
  plus 1, else 1.

Generation:
- `resolve`/`scalars`: writes ordered by (rank, seq); the last wins, the
  others form the chain, strongest first. `None` means no file set the key.
- `assemble(spec)`, over the records by rank, each file's entries and
  operations in written order:
  - within one file: `Keep` keeps duplicates (both apply); `Replace` lets a
    later entry replace the earlier one with the same identity, at the
    later position; `MergeFields` merges per field; `Error` cannot occur in
    a record (treated as `Replace`);
  - across files: the first entry of a file with an identity replaces every
    lower-rank entry with that identity (`Replace`), or is merged per field
    into the first of them, which keeps its position (`MergeFields`; further
    lower entries with that identity, possible only in a list that keeps
    duplicates in a file, fold into the first in order, so no field is
    lost); entries without identity accumulate;
  - `remove` drops matching entries of lower ranks and earlier matching
    entries of the same file (an entry matches when its identity has every
    field of the given identity with the same value: a subset matches);
    `reset_list` drops every lower-rank entry and the earlier entries of the
    same file;
  - order: `LastWins` puts lower ranks first, `FirstMatch` higher ranks
    first; a file's entries keep their written order;
  - `merged_from` lists every contributing origin, weakest first (a single
    entry lists its own origin); the merged entry's origin is the strongest
    contribution's; merged fields keep their first position, new fields are
    appended.
- `record(file)` finds a record by discovered or resolved path.
- `changed_keys`/`changed_lists` compare values (or assembled entries:
  fields, identity, origins) and the place an origin names (file, line,
  layer kind), not ranks or seqs, which shift whenever a module is added or
  removed. A key or entry present in only one generation is a change.
- `required_paths` is the union of the records' required paths and of
  `failed_required`, in order: a file that failed contributes the paths of
  the record it reuses, if any, and the helpers it required before failing,
  so that fixing a broken helper reloads (spec 2.3, 3.5).

Delivered differences: `Recorder::new` takes the previous generation and
`Recorder::finish` takes none; `Generation` has `failed_required`. Writes
and entries order by `(rank, seq)`; a reused record's seqs come after the
evaluated files' seqs, so ordering by seq alone is not rank order.
`remove` matches by identity subset. `Origin::file` names the planned path
(as discovered) for a file's own code, not its real path, and
`Origin::line` is the line Lua records for the call. `Recorder` is
`Send + Sync` (the contract asks only `Send`).

## A.6 lua (feature eval; everything here is !Send because it takes &mlua::Lua)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvKind {
    /// hyperwm.lua: mlua ALL_SAFE libraries.
    Trusted,
    /// Restricted (spec 9.1).
    Data,
    /// State file.
    Empty,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub per_file: Duration,
    pub per_generation: Duration,
    pub memory: Option<usize>,
}
impl Limits {
    pub const HYPERWM: Limits; // 1.5 s, 3 s, None
    pub const DATA: Limits;    // 250 ms, 500 ms, Some(32 MiB)
}

/// Spec 2.2's message for a write to the shared base; read_only's `what` for the base.
pub const BASE_READ_ONLY: &str =
    "shared globals are read-only; use a local or a helper module (lib/)";

/// A new state with the libraries of `kind`, the memory limit set, package.path/cpath emptied.
pub fn new_state(kind: EnvKind, limits: &Limits) -> mlua::Result<mlua::Lua>;
/// A read-only proxy of `table`; writes raise "<what> is read-only ...".
pub fn read_only(lua: &mlua::Lua, table: mlua::Table, what: &str) -> mlua::Result<mlua::Table>;
/// A fresh per-file _ENV over a read-only `base` (Data: fresh std table copies; _G = the env).
pub fn file_env(lua: &mlua::Lua, base: &mlua::Table, kind: EnvKind) -> mlua::Result<mlua::Table>;

/// Installs the generation's require (spec 2.3).
pub fn install_require(
    lua: &mlua::Lua,
    plan: Rc<Plan>,
    kind: EnvKind,
    on_resolved: Rc<dyn Fn(&Path)>,
) -> mlua::Result<RequireControl>;
pub struct RequireControl { /* private */ }
impl RequireControl {
    /// Before running a planned file.
    pub fn enter_file(&self, file: &PlannedFile, env: &mlua::Table);
}

/// Reads the file and compiles it in text mode without running it.
pub fn precheck(lua: &mlua::Lua, file: &PlannedFile) -> Result<Vec<u8>, ConfigError>;

/// Runs a prechecked chunk named "@<real_path>" in `env`. With `budget`, an instruction
/// hook enforces Limits (HyperWM may pass None and keep its own watchdog).
pub fn run_file(
    lua: &mlua::Lua,
    file: &PlannedFile,
    bytes: &[u8],
    env: mlua::Table,
    budget: Option<&mut Budget>,
) -> Result<(), ConfigError>;

pub struct Budget { /* private */ }
impl Budget {
    /// The generation's time starts now.
    pub fn new(limits: &Limits) -> Budget;
}

/// File and line of the first Lua (non-C) caller; chunk names "@/abs" give the path.
pub fn caller(lua: &mlua::Lua) -> Option<(PathBuf, Option<u32>)>;
```

- `new_state`: `Trusted` loads mlua's `ALL_SAFE` (`io`, `os`, `package`,
  `coroutine`, `load` present; no `debug`; no C modules) and then sets
  `package.path` and `package.cpath` to `""`, removes `package.loadlib`
  and empties `package.searchers`. `Data` loads `string`, `table`, `math`,
  `utf8` and `os` (only for `file_env`'s copies); `Empty` loads the base
  library only. `limits.memory` becomes the state's memory limit. The
  time-limit hook (a global hook every 1000 instructions, inherited by
  coroutines that Lua code creates) is installed, and the state's `pcall`,
  `xpcall`, `coroutine.resume` and `coroutine.close` are wrapped so that
  they re-raise the time-limit error once a file's time is up: Lua code
  cannot catch it and keep looping. Yields through these functions keep
  working (the wrappers are Lua functions). Once the time is up, the hook
  also raises on every instruction of the thread it stopped (until
  `run_file` returns and restores the interval), so places that catch
  errors without a wrapper, such as a `load` reader function, cannot keep
  the file running either. Limits of the hook: Lua runs `__gc` finalizers
  with hooks off, so an endless finalizer (only `Trusted` code has
  `setmetatable`) cannot be stopped, and neither can a single long C call
  (a pathological pattern in `string.find`/`gsub`).
- `read_only`: an empty proxy whose metatable has `__index = table`,
  `__newindex` raising `"<file>:<line>: <what> is read-only (cannot set
  'key')"` (the writer's position), `__pairs` and `__len` over `table`, and
  `__metatable = "read-only"`, so `getmetatable` cannot reach the table
  behind it. A `what` that itself contains "read-only" is used as the whole
  message: the base passes `BASE_READ_ONLY`, the API tables pass their
  global's name (`hypershell is read-only (cannot set 'x')`).
- `file_env`: `Trusted` and `Data` give a fresh table whose own metatable
  has `__index = base`, with `_G` naming the table itself, so a global
  assignment stays in the file. `Data` adds fresh copies of `string`,
  `table`, `math` and `utf8` and an `os` with only `getenv`, `time`, `date`
  and `clock`, taken from the state's real libraries; a file may change its
  copies, later files get their own, and the real string metatable stays
  unreachable. The base of a data file must hold only spec 9.1's
  functions; `data::evaluate` builds it (`pairs`, `ipairs`, `next`, `type`,
  `tostring`, `tonumber`, `select`, `error`, `assert`, `pcall`, `xpcall`,
  `rawequal`, `rawlen`, `print` to the log, and the API global). `Empty`
  gives a fresh empty table without metatable and ignores `base`.
- `install_require`: replaces the state's global `require`, and
  `enter_file` sets it in each file's environment (helpers get it too).
  `require(name)` tries `<lib>/<name>.lua` and `<lib>/<name>/init.lua`,
  where `<lib>` is `Plan::lib_dir` of the current planned file and dots in
  `name` become `/` (an empty component is an invalid name). `Trusted` also
  takes `./x` and `../x` relative to the directory of the file that calls
  `require` (a helper's own directory inside a helper), `~/x` (`$HOME`) and
  absolute paths, each as given and with `.lua` appended, normalised
  lexically; `Data` refuses them ("data files load helpers only from
  <lib>"). A missing module lists the paths tried. After realpath, a
  planned entry (`Plan::is_planned_entry`, checked for the found and the
  real path) is refused with spec 2.3's message, `modules of <dir>.d load
  automatically; shared code belongs in a sub-directory such as
  <dir>.d/lib/`, or for a main file `<path> is a settings file that loads
  automatically; shared code belongs in a sub-directory such as
  <program>.lua.d/lib/`. Every resolution (also a cache hit through another
  path) passes the found path and, when different, its real path to
  `on_resolved`. The cache is keyed by real path and starts empty at every
  `enter_file`, so a helper runs once per requiring file, as a chunk named
  `@<real path>` in a fresh `file_env` over the requiring file's base
  (taken from `env`'s metatable) with arguments `(name, real path)`; a
  `nil` result caches as `true`; a require cycle is an error. Errors carry
  the position of the `require` call and fail the requiring file.
- `precheck` reads `file.path` and compiles it as `@<real_path>` in text
  mode (a binary chunk is a syntax error); errors are `ConfigError`s with
  the line.
- `run_file` compiles the bytes again with `env` as `_ENV` and calls the
  chunk. With a budget, the file may run `per_file`, and at most until
  `per_generation` (counted from `Budget::new`) is used up; a file that
  starts after that fails at once with `not evaluated: the time limit of N
  ms per generation was used up`. The hook's errors give `stopped: the file
  ran longer than N ms` or `stopped: the time limit of N ms per generation
  was used up`, with the line where the hook stopped the file. A limit too
  large for the clock (`Duration::MAX`) counts as no limit. A state made
  elsewhere gets the hook at its first budgeted `run_file` (never from
  `precheck` or `require`); a program that installs its own global hook
  afterwards replaces it and passes `None`. Memory errors give `not enough
  memory: the limit of N MiB was reached`.
- Every `ConfigError` from `precheck` and `run_file` carries the position
  separately: `file` is the planned path (as discovered) for positions in
  the file itself and the helper's real path for positions in a helper;
  `message` is Lua's message without the position and without mlua's
  traceback. Lua shortens long chunk names (`...` plus the end of the path);
  the module maps them back to the chunks it loaded, the failing file's own
  chunk first.
- `caller` walks the stack from level 0, skips C frames and the module's
  own wrapper chunks, and returns the first Lua frame: the path of an
  `@`-named chunk (Lua's short source name for other chunks) and its
  current line. For a call that is the line Lua records for it: the line
  where the call's argument starts, usually the call's first line
  (`f` and `{` on separate lines give the line of `{`).
  `None` outside any Lua call.

Delivered differences: `BASE_READ_ONLY` is an added constant (HyperWM builds
its trusted base with the same message). A `what` containing "read-only" is
the whole message of `read_only`. `run_file` installs the time-limit hook
lazily on states not made by `new_state`.

## A.7 data (feature eval)
```rust
/// What a data-only file offers: <global>.config{}, .get(path), one function per list,
/// .remove(list, identity), .reset_list(list).
#[derive(Clone)]
pub struct DataApi {
    pub program: Program,
    pub catalogue: Arc<Catalogue>,
    pub lists: Vec<ListSpec>,
}

/// One generation of a data-only file. Creates and drops its own Lua state;
/// callable on any thread; never panics on user input.
pub fn evaluate(api: &DataApi, plan: &Plan, previous: Option<&Snapshot>, limits: &Limits) -> Snapshot;

/// Owned result. Send + Sync.
#[derive(Clone, Debug)]
pub struct Snapshot { /* private: Generation + resolved values + assembled lists + Arc<Catalogue> */ }
impl Snapshot {
    pub fn generation(&self) -> &Generation;
    /// Effective value, falling back to the catalogue default.
    pub fn get(&self, key: &KeyPath) -> Option<&Value>;
    pub fn get_dotted(&self, key: &str) -> Option<&Value>;
    /// None = built-in.
    pub fn resolved(&self, key: &KeyPath) -> Option<&Resolved>;
    pub fn list(&self, name: &str) -> &[Assembled];
    pub fn errors(&self) -> &[ConfigError];
    pub fn changed(&self, previous: &Snapshot) -> BTreeSet<KeyPath>;
    #[cfg(feature = "serde")]
    pub fn sources_report(&self) -> report::SourcesReport;
    #[cfg(feature = "serde")]
    pub fn files_report(&self) -> report::FilesReport;
}
```

- `evaluate` follows spec 3.1 for data files. It creates a `Data` state
  (`new_state`), builds the API table and a base of spec 9.1 (both wrapped
  with `read_only`), installs `require` (`EnvKind::Data`; resolved paths go
  to the current file's `FileRecord::required`), pre-checks the syntax of
  every planned file that is not refused, then evaluates the files in plan
  order (ascending rank), each with `begin_file`, a fresh `file_env`,
  `enter_file` and `run_file` under one `Budget`, and `end_file_ok` or
  `end_file_failed`; a garbage collection runs after each file. Refused
  files are never begun. It then calls `Recorder::finish` with the previous
  snapshot's generation, appends the non-fatal errors, resolves every key
  (`Generation::scalars`) and assembles every list of `api.lists`, and drops
  the state before returning. When the state, the API or the base cannot
  be made, or memory runs out outside a file, the generation is aborted:
  the result is `previous` with the error appended (generation unchanged),
  or without a previous snapshot a generation whose files are all skipped
  ("the file was not evaluated") plus the error. A panic is caught and
  treated the same way.
- The API global is `Program::api_global()` (`hypershell`, `hyperde`):
  - `config(t)`: nested tables flatten to key paths while
    `Catalogue::is_leaf` is false; `:` separates like `.`; a dotted string
    key equals nested tables. At a map position (the next segment of a
    catalogue key with `*` there) the key is taken whole, dots included.
    Keys of one table apply in bytewise order. A leaf is converted with
    `Value::from_lua` and checked with `Catalogue::check`; the write
    records the normalised value. An unknown key or an invalid value skips
    only that key, with `file:line: unknown config key 'a.b'` and
    `file:line: error setting 'a.b': <message>`; a non-table value for a
    section gives `error setting 'a': 'a' is a section; expected a table,
    got ...`; a non-string key gives `keys of config must be strings, got
    [1]`; a non-table argument gives `<global>.config expects a table, got
    ...`. A `Lenient` catalogue ignores unknown keys and non-string keys
    silently (invalid values of known keys are still reported).
  - Every API function takes a fixed number of arguments (`config`, `get`,
    `reset_list` and the list functions one, `remove` two). More is an
    error, `<global>.<function> expects 1 argument, got 2 (call it with
    '.', as in <global>.<function>(...), not with ':')`, because a call
    with `:` passes the API table first and would otherwise be ignored
    silently. For `get` it fails the file; for the others it skips the
    call.
  - `get(path)`: `path` is a dotted string or a list of segments; returns
    `Recorder::staged`, else the catalogue default, else `nil`. A bad
    argument raises an error at the caller's `file:line`, which fails the
    file.
  - One function per `ListSpec` under its name and each alias (a name equal
    to `config`, `get`, `remove` or `reset_list` is skipped with a logged
    error). The argument is one table of named fields, converted with
    `Value::from_lua` and sorted by name; a positional field
    (`<list>: fields must be named, got [1]`), a field that does not convert
    (`<list>: field 'x': ...`), a non-table argument and the recorder's
    errors (the spec's identity message, `duplicate <list> entry {...}`)
    skip the entry with `file:line: <message>`.
  - `remove(list, identity)` and `reset_list(list)` go to the recorder; its
    errors (`unknown list 'x'`, `<list>: unknown identity field 'x'`, ...)
    are non-fatal `file:line:` errors and nothing is removed.
  - The API table is read-only: `<global> is read-only (cannot set 'x')`
    fails the file.
  - Provenance: `caller` gives the file and the line Lua records for the
    call (where its argument starts); the file is the planned path (as discovered, so a symlinked main file or
    module is named where the plan found it, inside `$CFG`) for the file's
    own code and the helper's real path for helper code. The recorder adds
    the current planned file's rank and kind. Non-fatal errors name the
    same file.
- The non-fatal errors of a generation come after the settle errors in
  `Generation::errors`, in the order they were made, also for a file that
  failed later. At most 100 are listed per file and generation; the rest
  are counted in one more error, `N more errors of this file not listed`
  (the planned path, no line), so a loop over a bad key cannot flood the
  log and the snapshot.
- `Snapshot`: `get` gives the resolved value, else the catalogue default
  (map positions included); `get_dotted` parses with
  `KeyPath::parse_dotted`; `list` accepts the name or an alias and gives an
  empty slice for an unknown list; `errors` is the generation's errors;
  `changed` is `Generation::changed_keys`. `sources_report` lists every key
  set in a file (`effective: None`) and every assembled entry (index from
  0 per list, fields as a map, later duplicates win), `runtime` empty;
  `files_report` lists every planned file with its status, error, check
  warning and dropped callbacks, `config_dir` and `main_file` (after the
  override) from the plan, `autoreload: true`, `unmigrated: None`.

Delivered differences: list functions exist under each `ListSpec` name and
alias, so hyperde-config gives its `services` list the alias `service` for
`hyperde.service{}`. Writes record the catalogue-normalised value. Calls
with too many arguments are errors, and non-fatal errors are capped at 100
per file and generation.

## A.8 watch (feature watch)
```rust
#[derive(Clone, Debug, PartialEq)]
pub struct WatchSet {
    pub main: PathBuf,
    pub module_dir: PathBuf,
    /// Helpers + symlink targets.
    pub extra_files: Vec<PathBuf>,
    /// Defaults main files and .d dirs.
    pub defaults: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
pub struct Debounce { pub quiet: Duration, pub max: Duration } // Default: 150 ms, 1 s

/// inotify watcher filtered to one program's files (spec 3.5). Send; not Sync.
pub struct Watcher { /* private */ }
impl Watcher {
    pub fn new(set: &WatchSet, debounce: Debounce) -> io::Result<Watcher>;
    /// After every generation.
    pub fn update(&mut self, set: &WatchSet) -> io::Result<()>;
    /// Register readable on any loop.
    pub fn fd(&self) -> BorrowedFd<'_>;
    /// Drain events; ignore foreign names.
    pub fn on_readable(&mut self, now: Instant) -> io::Result<()>;
    /// When poll must run next.
    pub fn deadline(&self) -> Option<Instant>;
    pub fn poll(&mut self, now: Instant) -> Option<Trigger>;
    /// Echo suppression.
    pub fn mark_own_write(&mut self, path: &Path, hash: ContentHash);
    /// misc:disable_autoreload
    pub fn set_enabled(&mut self, on: bool);
}

#[derive(Clone, Debug)]
pub struct Trigger { pub changed: Vec<PathBuf>, pub own_writes_only: bool }

#[cfg(feature = "core-loop")]
pub fn attach(
    event_loop: &hypertk_core::EventLoop,
    watcher: Rc<RefCell<Watcher>>,
    on_trigger: impl FnMut(Trigger) + 'static,
) -> io::Result<Vec<hypertk_core::Registration>>;
```

What the watcher follows (spec 3.5): directories are watched, never single
files, so rename-over saves are seen.
- The main file: its name in its directory; other names there are dropped
  (a save of `hyper-shell.lua` never wakes HyperWM's watcher in the same
  `$CFG`).
- The module directory: create, delete, moved from, moved to,
  close-after-write and attribute changes of module names (ending in
  `.lua`, not starting with `.`, not ending in `~`); its creation and
  removal through its name in the parent directory.
- `extra_files` (helpers and symlink targets): each by name in its
  directory.
- `defaults`: a path ending in `.d` is a module directory (as above),
  anything else a file.
- Editor temporary names (`.#*`, `*~`, `*.swp`, `4913`) never count.
- A directory that does not exist yet is followed through its nearest
  existing ancestor. When a watched layout changes (a directory appears,
  or a watched one is deleted or moved away) the watches are rebuilt at
  the end of `on_readable` and the event counts as a change, so a file
  written right after its new directory is never missed. A directory
  created again under the same name gets a fresh watch.
- Every rebuild and every `update` checks that each watched path still
  names the directory it watches (device and inode, symlinks followed);
  when it does not (a symlinked module directory pointed elsewhere, a
  directory replaced), the old watch is dropped and the path is watched
  again. A retargeted module-directory symlink is seen at once through its
  name in the parent; a symlinked `$CFG` that is pointed elsewhere is
  followed from the next `update` (its parent is not watched).
- A queue overflow counts as a change of the main file (events were lost).

Debounce: the first event of a burst starts it; `deadline()` is
`min(last event + quiet, first event + max)`, computed from the `now`
values given to `on_readable`; `poll(now)` returns the trigger once `now`
reaches it. `Trigger::changed` lists the paths in the order first seen
(the watch set's spelling: `main`, `module_dir/<name>`, the helper or
target path, or a directory that appeared or vanished, such as the module
directory or `$CFG`).

Echo marks: `mark_own_write(path, hash)` keeps the mark by the resolved
path, so a trigger naming any spelling of the file finds it (a module
reached through a symlinked module directory is named both through the
directory and by its real path, and the writer may mark either). When a
trigger is built, a changed path whose file has a mark is read; it is an
own write when its content hashes to the mark. `own_writes_only` is true
when every changed path was one. A mark is used up by the first trigger
that names its file.

`set_enabled(false)` drops the pending burst; while disabled, events are
drained and dropped (the watches stay). `update` keeps a pending burst.
Watches that cannot be added because of permissions are logged and
skipped; other failures (such as the inotify watch limit) are returned
after every other watch was tried.

`attach` returns one `Registration` (the fd). The debounce timer
(`hypertk_core::Timer`) is owned by that registration's callback and armed
for `deadline()` after every read and every trigger, so dropping the
returned registrations stops both. `on_trigger` runs on the loop's thread
with no borrow of the watcher held: it may call `update` or
`mark_own_write`.

Delivered differences: `Watcher` implements `Debug`. Inside a module
directory only module names count; spec 3.5 lists all events of the
directory minus editor temporaries, which module names exclude anyway (a
change to `README` or `x.txt` there cannot change the configuration).

## A.9 write and state
```rust
/// Content hash + length; in-process comparisons only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContentHash { pub hash: u64, pub len: u64 }
pub fn content_hash(bytes: &[u8]) -> ContentHash;

/// flock on Locations::lock_path(). Send.
pub struct SettingsLock { /* private */ }
impl SettingsLock {
    pub fn acquire(loc: &Locations, timeout: Duration) -> Result<SettingsLock, WriteError>;
}

#[derive(Clone, Debug)]
pub struct FileSnapshot {
    pub path: PathBuf,
    /// Symlink resolved.
    pub target: PathBuf,
    pub exists: bool,
    pub bytes: Vec<u8>,
    pub hash: ContentHash,
}
/// A missing file gives exists = false and empty bytes.
pub fn read_for_edit(path: &Path) -> Result<FileSnapshot, WriteError>;
/// Re-reads target under the lock; Conflict when its hash differs from base.hash; else temp
/// file in the same dir, fsync, rename; keeps mode/owner (new: 0644 under umask; creates the
/// parent dir 0755). Returns the new hash for Watcher::mark_own_write.
pub fn write_atomic(lock: &SettingsLock, base: &FileSnapshot, new: &[u8]) -> Result<ContentHash, WriteError>;
/// O_EXCL create (skeletons); Ok(false) when it exists.
pub fn create_exclusive(path: &Path, bytes: &[u8]) -> Result<bool, WriteError>;

#[derive(Debug)]
pub enum WriteError {
    Conflict { path: PathBuf },
    LockTimeout { path: PathBuf },
    NotWritable { path: PathBuf, reason: String },
    Io { path: PathBuf, source: io::Error },
}

/// The machine-written state file (spec 1.3, 4.4). Send.
pub struct StateFile { /* private */ }
impl StateFile {
    /// A corrupt file is renamed <name>.lua.corrupt-<ts> and reported; the state starts empty.
    pub fn load(loc: &Locations, name: &str, catalogue: Arc<Catalogue>) -> (StateFile, Option<ConfigError>);
    /// Falls back to the catalogue default.
    pub fn get(&self, key: &KeyPath) -> Option<&Value>;
    pub fn values(&self) -> &BTreeMap<KeyPath, Value>;
    /// Lock held: re-read, merge (None = remove), write.
    pub fn update(&mut self, lock: &SettingsLock, changes: &[(KeyPath, Option<Value>)]) -> Result<ContentHash, WriteError>;
    /// After a trigger; Ok(true) when values changed.
    pub fn reload(&mut self) -> Result<bool, ConfigError>;
    pub fn path(&self) -> &Path;
}
```

`content_hash` is 64-bit FNV-1a plus the length (fixed across runs, not
cryptographic).

`SettingsLock::acquire`: creates `$XDG_RUNTIME_DIR/HyperDE` with mode 0700
when needed, or, without a runtime directory, `$CFG` (0755 under the
umask) for `$CFG/.settings.lock`; opens the lock file (0600) and polls
`File::try_lock` every 10 ms until `timeout` (`LockTimeout`). `flock`
conflicts between open files, so two acquisitions in one process exclude
each other too. Dropping the lock releases it.

`read_for_edit`: `target` is the path with every symlink resolved; a
dangling link resolves to where it points, a missing file to its
directory's real path plus its name.

`write_atomic`: a file that appeared or vanished since `base` was read is
a `Conflict` too, and so is an existing file whose path now resolves to
another target (a symlink pointed elsewhere). A file the caller may not
write (`access(W_OK)` fails: a read-only file, which the rename would
replace anyway) is `NotWritable`. The temporary file is `.<name>.tmp-<pid>-<n>` in the
target's directory; an existing file's mode is copied exactly and its
owner and group are kept with `fchown` (when that fails, nothing is
written: `NotWritable`); a new file is created 0644 under the umask and a
missing parent directory 0755. After the rename the directory is fsynced
(a failure there is only logged). Permission errors and read-only file
systems are `NotWritable`, other failures `Io`.

`create_exclusive` also creates a missing parent directory (0755) and
fsyncs the file; a dangling symlink counts as existing.

`StateFile`:
- Format: a header line, then `return { version = 1, values = { ... } }`.
  The header is `-- machine-written; do not edit; settings belong in
  <program>.lua` for a name `<program>-state` (so `hyper-shell-state`
  gives the spec's line) and `-- machine-written; do not edit` otherwise.
  `values` is a tree that the catalogue cuts into keys: a path the
  catalogue knows is a key (its whole value, maps included), a section is
  descended into. Keys are written as identifiers, or `["..."]` when they
  are not identifiers or are reserved words; floats always with a fraction
  or exponent (infinities and NaN as `(1/0)`, `(-1/0)`, `(0/0)`); integers
  in decimal (`i64::MIN` in hexadecimal); strings double-quoted and
  escaped; nil is never written.
- `load` evaluates the file in a fresh Lua state without libraries, in an
  empty environment, text mode only, chunk name `@<path>`, with a 32 MiB
  memory limit and a 1 s time limit (an instruction hook). A file that
  fails to evaluate, does not return a table, has no `version = 1`, or
  whose `values` is not a table with named fields is renamed
  `<name>.lua.corrupt-<YYYYMMDDTHHMMSSZ>` (UTC; `-1`, `-2`, ... when the
  name is taken; never replacing a file) and reported in the returned
  `ConfigError`; the state starts from built-ins. An unreadable file is
  reported and left alone.
- Only catalogue keys with `Storage::State` are values. A value that fails
  its key's type check is dropped with a warning. Entries for other paths
  (unknown keys, or setting keys) are kept as written and written back
  unchanged by `update`, so a program with an older catalogue does not
  erase a newer program's keys.
- `update`: every changed key must be a catalogue key with
  `Storage::State` and a value that passes its type (`Some(Value::Nil)`
  removes like `None`); otherwise nothing is written and the result is
  `WriteError::NotWritable` naming the state file. `$STATE` is created
  with mode 0700 when missing. The file is re-read under the lock (a file
  that became corrupt is renamed as in `load` and logged), the changed
  keys are merged, and the file is written with `write_atomic`.
- When the file re-read by `update` held other values than the
  `StateFile` knew (another writer's change no reload has reported yet),
  the next `reload` returns `Ok(true)` even though the file then hashes to
  the own write: the echo of an own write must not hide the other
  writer's keys merged into it.
- `reload` returns `Ok(false)` without parsing when the content hash is
  that of the last read or write (unless a change is still unreported, as
  above). A corrupt file is renamed and reported (`Err`), and the values
  become empty (the built-ins); if there were values, the next successful
  `reload` returns `Ok(true)`.
- `StateFile` does not need feature `edit`.

Delivered differences: `SettingsLock` and `StateFile` implement `Debug`.
`WriteError::NotWritable` also reports a change that `StateFile::update`
refuses (an unknown key, a setting key, a value of the wrong type), since
the contract's error has no variant for invalid values. `StateFile` keeps
entries it does not know as state keys and writes them back unchanged.
`write_atomic` adds two refusals to the contract's: `Conflict` for a path
that resolves to another file than `base.target`, and `NotWritable` for a
file the caller may not write. `StateFile::reload` also reports a change
that an earlier `update` merged in. `StateFile` needs feature `eval` (it
evaluates the file).

## A.10 report (the W1/S2 wire format)

The types exist with any feature set (every module reports
`ConfigError`s); feature `serde` adds `Serialize` and `Deserialize`.

```rust
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ConfigError {
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    pub message: String,
}
// Display: "file:line: message" (as configerrors lines); "file: message"
// without a line; "message" without a file.

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct OriginReport {
    pub layer: LayerKind,
    pub rank: u32,
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    pub seq: u64,
}
impl From<&Origin> for OriginReport;

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ChainItem { pub value: Value, pub origin: OriginReport }

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct OptionSource {
    /// KeyPath Display: "general.gaps_in"
    pub key: String,
    /// As written.
    pub value: Value,
    /// HyperWM: getoption text of the parsed value.
    pub effective: Option<String>,
    pub origin: OriginReport,
    /// Strongest first.
    pub chain: Vec<ChainItem>,
}

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct EntrySource {
    /// Lua list name.
    pub list: String,
    /// Position in the assembled list (HyperWM counts from 0).
    pub index: u32,
    pub identity: Option<BTreeMap<String, String>>,
    pub fields: BTreeMap<String, Value>,
    pub origin: OriginReport,
    pub merged_from: Vec<OriginReport>,
    pub has_callback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "snake_case"))]
pub enum RuntimeKind { Keyword, Eval, Callback }

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct RuntimeSource {
    pub key: Option<String>,
    pub list: Option<String>,
    pub value: Value,
    pub kind: RuntimeKind,
}

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct SourcesReport {
    pub generation: u64,
    pub program: Program,
    /// Only keys set somewhere; absent = builtin.
    pub options: Vec<OptionSource>,
    pub lists: Vec<EntrySource>,
    /// HyperWM only.
    pub runtime: Vec<RuntimeSource>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "snake_case"))]
pub enum FileStatusReport { Ok, ReusedLastGood, Skipped, Refused }
impl From<&FileStatus> for FileStatusReport;

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileReport {
    pub path: PathBuf,
    pub layer: LayerKind,
    pub rank: u32,
    pub status: FileStatusReport,
    pub error: Option<ConfigError>,
    pub warning: Option<String>,
    pub dropped_callbacks: u32,
}

#[derive(Clone, Debug, PartialEq)] #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FilesReport {
    pub generation: u64,
    pub program: Program,
    pub config_dir: PathBuf,
    /// After overrides.
    pub main_file: PathBuf,
    pub safe_mode: bool,
    /// HyperWM: !misc:disable_autoreload; data programs: true.
    pub autoreload: bool,
    /// Text of the "not migrated" notice. Kept in the frozen API; always None,
    /// since there is no migration (HyperWM's docs/CONFIG.md section 12).
    pub unmigrated: Option<String>,
    pub files: Vec<FileReport>,
    pub errors: Vec<ConfigError>,
}
```

`Value` is serialised untagged: integers as JSON integers, floats always
with a fraction, `Function` as null. A serde_json round trip keeps `Int`
and `Float` apart. serde_json writes a non-finite float (NaN, infinity) as
null, which comes back as `Nil`. `Program` serialises as `"hyperwm"`, `"hyper-shell"`,
`"hyperde"`; `LayerKind` as `"builtin"`, `"defaults"`, `"mode_defaults"`,
`"module"`, `"main"`, `"runtime"`.

Delivered differences: the types are compiled without `serde` too; they
derive `PartialEq` (and the two enums `Eq`); `From<&Origin> for
OriginReport` and `From<&FileStatus> for FileStatusReport` are added so
that HyperWM's IPC and `Snapshot`'s reports share one mapping.

## A.11 Threading summary

| Send + Sync | Send only | !Send |
|---|---|---|
| `Locations`, `Plan`, `Catalogue`, `Generation`, `Snapshot`, the report types, `SettingsLock`, `StateFile`, `Recorder`, `DataApi`, `WatchSet`, `Debounce`, `Trigger` | `Watcher` | everything that takes `&mlua::Lua`, and `RequireControl` (it holds `Rc`s); `Limits`, `EnvKind` and `Budget` are plain data and `Send + Sync` |

The original contract asked only `Send` of `SettingsLock`, `StateFile` and
`Recorder`; they are also `Sync`, which callers may rely on.

`data::evaluate` is callable from any thread.

## Amendments to the original contract

Every difference from contract A of the original API contracts, in contract order. The sections above describe the delivered form; this list is what the owner of the original contract receives.

### A.1 paths

- **Program serde names**
  - Contract: #[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "snake_case"))] pub enum Program
  - Delivered: derive(Serialize, Deserialize) with per-variant #[serde(rename = "hyperwm" | "hyper-shell" | "hyperde")]
  - Reason: snake_case gives hyper_wm/hyper_shell/hyper_de, against C.1 (program `hyperwm`); the names now equal the file stems and the migration marker names.

- **Locations::with_safe_mode**
  - Contract: pub fn with_safe_mode(self, on: bool) -> Locations; // Safe mode from a command-line flag
  - Delivered: Same signature; true turns safe mode on, false keeps HYPERDE_SAFE_MODE's value (safe_mode |= on).
  - Reason: A missing --safe-mode flag must not cancel HYPERDE_SAFE_MODE=1, which hyperde passes to its children (spec 1.6).

- **Empty or relative HYPERDE_*_DIR**
  - Contract: PathError::NotAbsolute { var, value } (cases not stated)
  - Delivered: HYPERDE_CONFIG_DIR, HYPERDE_STATE_DIR and HYPERDE_DEFAULTS_DIR set but empty or relative are NotAbsolute (not ignored); empty or relative XDG_* values are ignored; HOME is read only when a directory falls back to it.
  - Reason: A rig must never fall back to the real configuration; spec 1.1 requires this only for HYPERDE_CONFIG_DIR, so the other two are an extension (open for the owner to confirm).

### A.2 plan

- **Rank constants**
  - Contract: pub struct Rank(pub u32); // Builtin = Rank(0); Runtime = Rank(u32::MAX)
  - Delivered: impl Rank { pub const BUILTIN: Rank = Rank(0); pub const RUNTIME: Rank = Rank(u32::MAX); }
  - Reason: Names the two fixed ranks of the contract comment; Recorder::origin uses RUNTIME outside a file.

- **Plan private fields**
  - Contract: pub struct Plan { pub program, pub locations, pub main_override, pub files }
  - Delivered: The same public fields plus private ones (discovery errors, planned entry paths of every layer and program).
  - Reason: errors() and is_planned_entry need storage; a Plan is made only with Plan::build, not with a struct literal.

- **Plan::main_override is absolute**
  - Contract: pub main_override: Option<PathBuf> (general rule: paths are absolute)
  - Delivered: Plan::build makes a relative override absolute (std::path::absolute, no file system access); main_override, planned paths, lib_dir and watch_set are absolute.
  - Reason: Keeps 'paths are absolute' for --config ./FILE (origins, FilesReport.main_file, the watcher).

### A.3 value

- **KeyPath::parse_dotted empty segments**
  - Contract: /// Splits on '.' and ':' (no map keys).
  - Delivered: Splits on '.' and ':' and drops empty segments ("a..b." gives [a, b]; "" the empty path).
  - Reason: An empty segment can never name a catalogue key.

- **Value::from_lua error cases**
  - Contract: /// A sequence becomes List, string keys become Map; mixed or other keys are an error.
  - Delivered: Also errors: functions, holes, non-UTF-8 strings and keys, userdata, threads, nesting deeper than 64 (cycles), more than 2^20 converted values (shared sub-tables count each time). An empty table becomes an empty Map. Tables are read raw.
  - Reason: No panic or hang on user input (shared sub-tables made the conversion exponential); a callback id belongs to the program that keeps the function.

- **Value serde behaviour**
  - Contract: Value is serialised untagged: integers as JSON integers, floats always with a fraction, Function as null.
  - Delivered: As written; deserialisation turns null into Nil (Function and non-finite floats come back as Nil) and an integer above i64::MAX into Float.
  - Reason: Function and NaN/infinity serialise as null and cannot round-trip; the unsigned case needs a defined result.

### A.4 catalogue

- **Catalogue derives**
  - Contract: pub struct Catalogue { /* private */ } (no derives)
  - Delivered: #[derive(Clone, Debug)] pub struct Catalogue { /* private */ }
  - Reason: A.7's Snapshot derives Debug and holds an Arc<Catalogue>.

- **Catalogue::new validation**
  - Contract: new validates: unique paths, defaults that pass their own type
  - Delivered: Also refuses an empty path, duplicate legacy ids, and a key that is also a section of other keys ("idle" and "idle.dim_ac", or a Map key "apps" next to "apps.*.enable").
  - Reason: Otherwise get, by_legacy_id and is_leaf would be ambiguous.

### A.5 stage

- **Origin::file and Origin::line (also C.1)**
  - Contract: pub file: Arc<Path>; pub line: Option<u32>; C.1: origin.file is the real absolute path, line is the first line of the call
  - Delivered: file: the planned path (as discovered) for a file's own code, the helper's real path for helper writes (data::evaluate); line: the line Lua records for the call, which is where the call's argument starts (lua::caller).
  - Reason: A symlinked main file or module must be named where the plan found it (statuses, errors and the settings app's writes through the symlink use that path); Lua 5.5 records a call at its argument's line, and hypertk-luaedit accepts that line.

- **Recorder::remove identity matching**
  - Contract: pub fn remove(&mut self, list: &str, identity: &Value, origin: Origin) -> Result<(), String> (matching not stated)
  - Delivered: Subset matching: an entry matches when its identity has every given field with an equal value ({ key = "Q" } removes every flavour of Q); an empty identity or a field outside identity_fields is an error.
  - Reason: Fills a gap; with full identities from parse_identity it is exact matching (open for the owner to confirm).

- **MergeFields position across files**
  - Contract: Assembled.merged_from: every origin that contributed (position not stated)
  - Delivered: The merged entry keeps the position where its identity first appeared (the weakest file); its origin is the strongest contribution; further lower duplicates fold into the first entry.
  - Reason: Fills a gap (spec 2.5 leaves the rule engine's order as [M]); HyperWM should confirm for named window and layer rules.

- **Recorder::new and Recorder::finish: the previous generation comes first**
  - Contract: pub fn new(plan: &Plan, lists: &[ListSpec]) -> Recorder; pub fn finish(self, previous: Option<&Generation>) -> Generation; staged: effective value so far (get_config during evaluation)
  - Delivered: pub fn new(plan: &Plan, lists: &[ListSpec], previous: Option<&Generation>) -> Recorder; pub fn finish(self) -> Generation. A failed file's reused record is visible to staged from its turn on, at its rank (a refused file's once a higher file begins).
  - Reason: Spec 2.2 and 3.1: on reload a failing file keeps its last good values while every other file applies, so a higher file that reads a value (get_config or get, read-modify-write) must see the kept value; with previous known only in finish, it saw the built-in or a weaker file's value, and the failure changed the higher file's result.

- **Generation::failed_required**
  - Contract: pub struct Generation { id, program, files, records, errors }; required_paths: union of every record's required paths
  - Delivered: A new field pub failed_required: Vec<PathBuf> (the helpers that files which failed in this generation required before they failed); required_paths is the union of the records' required paths and failed_required.
  - Reason: Spec 2.3 and 3.5: every helper a file required is watched; a failed file's record is discarded, so without this field a broken helper was not watched and fixing it triggered no reload.

- **Refused files on reload**
  - Contract: finish: settles failed files (reuse the previous plain record, else skip); spec 3.1 lists 'refused' among failures that keep the last good record
  - Delivered: As spec 3.1 says: a refused file reuses its last good record on reload (ReusedLastGood, the error "refused: <reason>"); without one it is Refused.
  - Reason: Not an amendment of the spec; the first delivery wrongly reused nothing for refused files, because the fleet's task said "refused files Refused", and this was corrected before the freeze.

- **Reused records' seqs**
  - Contract: pub seq: u64 // Global order within the generation
  - Delivered: A reused record's origins get fresh seqs after every seq handed out in the generation, in their old order; ordering by (rank, seq) is the rank order, seq alone is not.
  - Reason: Keeps seqs unique within a generation.

### A.6 lua

- **BASE_READ_ONLY constant**
  - Contract: (none)
  - Delivered: pub const BASE_READ_ONLY: &str = "shared globals are read-only; use a local or a helper module (lib/)";
  - Reason: Spec 2.2 fixes the base's message, and HyperWM builds its trusted base with read_only too.

- **read_only message**
  - Contract: /// A read-only proxy of `table`; writes raise "<what> is read-only ...".
  - Delivered: Writes raise "<file>:<line>: <what> is read-only (cannot set '<key>')"; a `what` that itself contains "read-only" is the whole message.
  - Reason: The base's spec message does not fit the pattern; one function serves both.

- **run_file hook installation and escalation**
  - Contract: With `budget`, an instruction hook enforces Limits (HyperWM may pass None and keep its own watchdog).
  - Delivered: new_state installs the hook (every 1000 instructions); a state made elsewhere gets it at its first budgeted run_file; once a deadline passes the hook raises on every instruction of that thread until run_file returns; pcall, xpcall, coroutine.resume and coroutine.close re-raise the time-limit error; a limit too large for the clock (Duration::MAX) is no limit.
  - Reason: mlua has one global hook per state; load reader functions and pcall catch errors; overflow-safe limits avoid a panic. Endless __gc finalizers and single long C calls cannot be stopped (documented).

- **file_env with EnvKind::Empty**
  - Contract: /// A fresh per-file _ENV over a read-only `base` (Data: fresh std table copies; _G = the env).
  - Delivered: Empty returns a fresh empty table without a metatable and ignores `base`.
  - Reason: Spec 9.1 and 4.4 give the state file an empty environment.

### A.7 data

- **List functions and aliases**
  - Contract: one function per list
  - Delivered: Each ListSpec is offered under its name and every alias (hypershell.services{} and hypershell.service{}); names equal to config/get/remove/reset_list are skipped with a logged error.
  - Reason: Spec 4.3 writes hyperde.service{} for the list services; hyperde-config must declare the alias "service".

- **Recorded write values**
  - Contract: Write.value: the value as written
  - Delivered: data::evaluate records the value Catalogue::check returns (an Int written as 2.0 becomes Int(2); an Int for a Double becomes Float).
  - Reason: Snapshot::get must return type-correct values; hypertk-luaedit is the authority on the literal text.

- **Arity errors and error cap**
  - Contract: (no arity rules; spec 3.2: a bad key skips only that key)
  - Delivered: Every API function takes a fixed number of arguments; more (typically a call with ':') is an error, non-fatal for config, list functions, remove and reset_list, fatal for get. At most 100 non-fatal errors are listed per file and generation, plus 'N more errors of this file not listed'.
  - Reason: Colon calls were silently ignored; a loop over a bad key flooded the log and the snapshot.

- **Aborted generations**
  - Contract: evaluate: never panics on user input
  - Delivered: When the state, the API or the base cannot be made, memory runs out outside a file, or a panic is caught, the result is `previous` with the error appended, or (without previous) a generation whose files are all skipped.
  - Reason: Fills a gap: evaluate returns a Snapshot, not a Result.

### A.8 watch

- **WatchSet, Debounce and Trigger**
  - Contract: pub struct Debounce { pub quiet: Duration, pub max: Duration } // Default: 150 ms, 1 s
  - Delivered: #[derive(Clone, Copy, Debug)] pub struct Debounce plus impl Default (150 ms, 1 s).
  - Reason: The contract comment implies Default.

- **Watcher Debug**
  - Contract: pub struct Watcher { /* private */ } (no derives)
  - Delivered: impl Debug for Watcher (written by hand: watched directories, pending changes).
  - Reason: Convenience for callers' derives and tests.

- **Module directory filter and echo marks**
  - Contract: spec 3.5: the .d's CREATE, DELETE, MOVED_FROM, MOVED_TO, CLOSE_WRITE, ATTRIB; mark_own_write: echo suppression
  - Delivered: Inside a module directory only module names count; editor temporary names are ignored everywhere; marks are keyed by the resolved path, so any spelling of a file finds its mark; watches re-check device and inode on every rebuild and update.
  - Reason: Module selection is by name (spec 1.2); a module in a symlinked .d is named twice; a retargeted directory symlink must not keep the old watch.

### A.9 write and state

- **WriteError::NotWritable for StateFile::update**
  - Contract: NotWritable { path, reason } (meaning not stated)
  - Delivered: StateFile::update returns NotWritable { path: <state file>, reason } for a change it refuses (unknown key, Storage::Setting key, wrong type, function, nil in a list); nothing is written.
  - Reason: WriteError has no variant for invalid values.

- **StateFile key handling and limits**
  - Contract: load: a corrupt file is renamed and reported, the state starts empty; update merges (None = remove)
  - Delivered: Only Storage::State keys are values; other entries are kept and written back unchanged; a value failing its type is dropped with a warning; Some(Value::Nil) removes like None; a wrong shape or version other than 1 is corrupt. Evaluation: no libraries, empty _ENV, text mode, 32 MiB and 1 s.
  - Reason: Programs with older catalogues share the file and must not erase newer keys. The limits are generous for large JSON strings (spec 9.1 could be read as Limits::DATA; open).

- **StateFile::reload reports merged changes**
  - Contract: reload(&mut self) -> Result<bool, ConfigError>: Ok(true) when values changed
  - Delivered: Also Ok(true), once, when an earlier update merged in another writer's values (the file then hashes to the own write), and after a reload reset non-empty values because of corruption.
  - Reason: The echo of an own write must not hide another writer's keys (spec 4.4).

- **write_atomic extra refusals**
  - Contract: Conflict when the target's hash differs from base.hash; keeps mode/owner
  - Delivered: Also Conflict when the file appeared or vanished, or base.path now resolves to another target; NotWritable when access(W_OK) fails with EACCES/EROFS or fchown cannot keep owner and group.
  - Reason: Spec 6.2(5) locks unwritable files; writing an old symlink target edits a file the program no longer reads.

- **Debug impls**
  - Contract: SettingsLock, StateFile without derives
  - Delivered: #[derive(Debug)] on SettingsLock and StateFile
  - Reason: Convenience for callers' derives and tests.

- **create_exclusive and SettingsLock::acquire create directories**
  - Contract: create_exclusive: O_EXCL create; acquire: flock on Locations::lock_path()
  - Delivered: create_exclusive creates a missing parent (0755 under the umask) and fsyncs; acquire creates $XDG_RUNTIME_DIR/HyperDE (0700) or, for the fallback lock, $CFG (0755).
  - Reason: Spec 1.5: the program creates $CFG before writing the skeleton.

- **StateFile feature gate**
  - Contract: (no feature named)
  - Delivered: Module `state` (StateFile) is compiled with feature `eval` only; it does not need `edit`.
  - Reason: StateFile evaluates the file with mlua.

### A.10 report

- **Report types without serde**
  - Contract: ### A.10 report (feature serde) with #[derive(..., Serialize, Deserialize)]
  - Delivered: All report types are always compiled; Serialize/Deserialize sit behind #[cfg_attr(feature = "serde", ...)].
  - Reason: Every module reports ConfigError, and hyperwm-config/hyperde-config build without serde.

- **Report type derives**
  - Contract: #[derive(Clone, Debug, Serialize, Deserialize)] (Copy for RuntimeKind, FileStatusReport)
  - Delivered: PartialEq added to all report types; RuntimeKind and FileStatusReport also PartialEq + Eq.
  - Reason: Needed for round-trip tests; lets consumers compare reports.

- **Report conversions**
  - Contract: (none)
  - Delivered: impl From<&stage::Origin> for OriginReport; impl From<&stage::FileStatus> for FileStatusReport
  - Reason: Snapshot's reports and HyperWM's j/configsources and j/configfiles share one mapping.

### A.11 threading

- **Threading of lock, state file and recorder**
  - Contract: Send only: Watcher, SettingsLock, StateFile, Recorder
  - Delivered: SettingsLock, StateFile and Recorder are Send + Sync; Watcher is Send, not Sync; RequireControl is !Send.
  - Reason: Stronger than the contract; callers may rely on it.

### A.12 precedence of main file and modules

- **Main file below its modules**
  - Contract: Each layer's modules are evaluated from the last name to the first, then its main file, so the main file wins over its modules (priority, highest first: main file, modules, mode overlay, defaults, built-ins).
  - Delivered: Each layer's main file is evaluated first, then its modules from the last name to the first, so the modules win. Priority, highest first: runtime layer, the user's modules, the user's main file, the overlay's modules, the overlay's main file, the defaults' modules, the defaults' main file, built-ins. Inside a module directory the order is unchanged. `LayerKind::Main` now sorts below `LayerKind::Module`; ranks follow the new evaluation order. A file sees (and may read) only what files of a lower rank set before it.
  - Reason: The settings app writes only the user's main file; with the main file below the modules, a user module is the place for hand-written overrides that the app must not change, and the app locks the settings such a module decides.
