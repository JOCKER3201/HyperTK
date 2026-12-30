//! Discovery, module order, ranks and file checks (spec 1.2, 2.1, 9.2).
//! HyperTK, no upstream counterpart.

mod common;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use common::{locations, make_dir, set_mode, tmp_dir, write_file};
use hypertk_luaconf::paths::Program;
use hypertk_luaconf::plan::{FileCheck, LayerKind, Plan, Rank, check_file};

fn names(plan: &Plan) -> Vec<String> {
    plan.files
        .iter()
        .map(|file| {
            file.path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn module_selection_and_bytewise_order() {
    let root = tmp_dir("plan-selection");
    let cfg = root.join("cfg");
    let dir = cfg.join("hyperwm.lua.d");
    for name in ["00-a.lua", "10-b.lua", "9-c.lua", "a.lua", "A.lua"] {
        write_file(&dir.join(name), "-- module\n");
    }
    // Not modules.
    write_file(&dir.join(".hidden.lua"), "");
    write_file(&dir.join(".#00-a.lua"), "");
    write_file(&dir.join("b.lua~"), "");
    write_file(&dir.join("notes.txt"), "");
    write_file(&dir.join("README"), "");
    make_dir(&dir.join("dir.lua"));
    make_dir(&dir.join("lib"));
    write_file(&dir.join("lib/helper.lua"), "");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        dir.join("fifo.lua"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o644),
        0,
    )
    .expect("make a fifo");
    // A symlink to a regular file is a module; to a directory it is not.
    write_file(&root.join("elsewhere/real.lua"), "");
    symlink(root.join("elsewhere/real.lua"), dir.join("50-link.lua")).unwrap();
    symlink(dir.join("dir.lua"), dir.join("60-dirlink.lua")).unwrap();
    // A dangling symlink is reported, not evaluated.
    symlink(root.join("missing.lua"), dir.join("70-dangling.lua")).unwrap();
    write_file(&cfg.join("hyperwm.lua"), "-- main\n");

    let loc = locations(&root, None, false);
    let plan = Plan::build(Program::HyperWm, &loc, None);
    assert_eq!(
        names(&plan),
        [
            "hyperwm.lua",
            "a.lua",
            "A.lua",
            "9-c.lua",
            "50-link.lua",
            "10-b.lua",
            "00-a.lua"
        ],
        "evaluation order: the main file first, then the modules, the last name first"
    );
    let ranks: Vec<u32> = plan.files.iter().map(|f| f.rank.0).collect();
    assert_eq!(ranks, [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(plan.files[0].kind, LayerKind::Main);
    assert!(plan.files[1..].iter().all(|f| f.kind == LayerKind::Module));
    assert!(
        plan.files.iter().all(|f| f.check == FileCheck::Ok),
        "{:?}",
        plan.files
    );

    let link = &plan.files[4];
    assert_eq!(link.path, dir.join("50-link.lua"));
    assert_eq!(link.real_path, root.join("elsewhere/real.lua"));

    assert_eq!(plan.errors().len(), 1, "{:?}", plan.errors());
    let error = &plan.errors()[0];
    assert_eq!(
        error.file.as_deref(),
        Some(dir.join("70-dangling.lua").as_path())
    );
    assert!(error.message.contains("dangling"), "{error}");

    assert!(plan.file(&dir.join("10-b.lua")).is_some());
    assert!(
        plan.file(&root.join("elsewhere/real.lua")).is_some(),
        "found by real path"
    );
    assert!(plan.file(&dir.join("b.lua~")).is_none());
}

/// Defaults (2 modules + main), overlay (1 module + main), user (2 modules + main).
fn layered_tree(name: &str) -> PathBuf {
    let root = tmp_dir(name);
    let defaults = root.join("defaults");
    write_file(&defaults.join("hyperwm.lua.d/10-d.lua"), "");
    write_file(&defaults.join("hyperwm.lua.d/20-d.lua"), "");
    write_file(&defaults.join("hyperwm.lua"), "");
    write_file(&defaults.join("hyperde/hyperwm.lua.d/30-o.lua"), "");
    write_file(&defaults.join("hyperde/hyperwm.lua"), "");
    write_file(&root.join("cfg/hyperwm.lua.d/00-u.lua"), "");
    write_file(&root.join("cfg/hyperwm.lua.d/50-u.lua"), "");
    write_file(&root.join("cfg/hyperwm.lua"), "");
    // Another program's files are not part of the plan.
    write_file(&root.join("cfg/hyper-shell.lua"), "");
    write_file(&root.join("cfg/hyper-shell.lua.d/00-s.lua"), "");
    root
}

fn kinds_and_paths(plan: &Plan, root: &Path) -> Vec<(u32, LayerKind, String)> {
    plan.files
        .iter()
        .map(|f| {
            let rel = f
                .path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            (f.rank.0, f.kind, rel)
        })
        .collect()
}

#[test]
fn ranks_with_the_mode_overlay() {
    let root = layered_tree("plan-overlay");
    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, Some("hyperde"), false),
        None,
    );
    use LayerKind::*;
    let expected = [
        (1, Defaults, "defaults/hyperwm.lua"),
        (2, Defaults, "defaults/hyperwm.lua.d/20-d.lua"),
        (3, Defaults, "defaults/hyperwm.lua.d/10-d.lua"),
        (4, ModeDefaults, "defaults/hyperde/hyperwm.lua"),
        (5, ModeDefaults, "defaults/hyperde/hyperwm.lua.d/30-o.lua"),
        (6, Main, "cfg/hyperwm.lua"),
        (7, Module, "cfg/hyperwm.lua.d/50-u.lua"),
        (8, Module, "cfg/hyperwm.lua.d/00-u.lua"),
    ];
    let got = kinds_and_paths(&plan, &root);
    let expected: Vec<(u32, LayerKind, String)> = expected
        .iter()
        .map(|(r, k, p)| (*r, *k, p.to_string()))
        .collect();
    assert_eq!(got, expected);
    assert!(plan.errors().is_empty(), "{:?}", plan.errors());
    assert!(Rank::BUILTIN < plan.files[0].rank && plan.files[7].rank < Rank::RUNTIME);
}

#[test]
fn ranks_without_the_overlay() {
    let root = layered_tree("plan-standalone");
    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, Some("standalone"), false),
        None,
    );
    use LayerKind::*;
    let got = kinds_and_paths(&plan, &root);
    let expected: Vec<(u32, LayerKind, String)> = [
        (1, Defaults, "defaults/hyperwm.lua"),
        (2, Defaults, "defaults/hyperwm.lua.d/20-d.lua"),
        (3, Defaults, "defaults/hyperwm.lua.d/10-d.lua"),
        (4, Main, "cfg/hyperwm.lua"),
        (5, Module, "cfg/hyperwm.lua.d/50-u.lua"),
        (6, Module, "cfg/hyperwm.lua.d/00-u.lua"),
    ]
    .iter()
    .map(|(r, k, p)| (*r, *k, p.to_string()))
    .collect();
    assert_eq!(got, expected);
}

#[test]
fn safe_mode_skips_the_user_layer() {
    let root = layered_tree("plan-safe");
    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, Some("hyperde"), true),
        None,
    );
    assert_eq!(plan.files.len(), 5);
    assert!(
        plan.files
            .iter()
            .all(|f| matches!(f.kind, LayerKind::Defaults | LayerKind::ModeDefaults))
    );

    let loc = locations(&root, None, false).with_safe_mode(true);
    let plan = Plan::build(Program::HyperWm, &loc, None);
    assert_eq!(names(&plan), ["hyperwm.lua", "20-d.lua", "10-d.lua"]);
    assert!(plan.files.iter().all(|f| f.kind == LayerKind::Defaults));
}

#[test]
fn explicit_main_file_replaces_only_the_user_layer() {
    let root = layered_tree("plan-override");
    let custom = root.join("custom/my.lua");
    write_file(&custom, "");
    write_file(&root.join("custom/my.lua.d/10-x.lua"), "");
    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, None, false),
        Some(&custom),
    );
    let got = kinds_and_paths(&plan, &root);
    assert_eq!(got.len(), 5);
    assert_eq!(got[3], (4, LayerKind::Main, "custom/my.lua".to_string()));
    assert_eq!(
        got[4],
        (5, LayerKind::Module, "custom/my.lua.d/10-x.lua".to_string())
    );
    assert_eq!(plan.main_override.as_deref(), Some(custom.as_path()));
    assert_eq!(
        plan.lib_dir(&plan.files[3]),
        root.join("custom/my.lua.d/lib")
    );
    assert_eq!(
        plan.lib_dir(&plan.files[4]),
        root.join("custom/my.lua.d/lib")
    );
}

#[test]
fn missing_directories_are_fine() {
    let root = tmp_dir("plan-empty");
    let plan = Plan::build(
        Program::HyperDe,
        &locations(&root, Some("hyperde"), false),
        None,
    );
    assert!(plan.files.is_empty());
    assert!(plan.errors().is_empty(), "{:?}", plan.errors());
}

#[test]
fn main_file_that_is_a_directory_is_reported() {
    let root = tmp_dir("plan-main-dir");
    make_dir(&root.join("cfg/hyperde.lua"));
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    assert!(plan.files.is_empty());
    assert_eq!(plan.errors().len(), 1);
    assert!(plan.errors()[0].message.contains("not a regular file"));
}

#[test]
fn lib_dirs_per_layer() {
    let root = layered_tree("plan-lib");
    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, Some("hyperde"), false),
        None,
    );
    let lib = |index: usize| plan.lib_dir(&plan.files[index]);
    assert_eq!(lib(0), root.join("defaults/hyperwm.lua.d/lib"));
    assert_eq!(lib(2), root.join("defaults/hyperwm.lua.d/lib"));
    assert_eq!(lib(3), root.join("defaults/hyperde/hyperwm.lua.d/lib"));
    assert_eq!(lib(4), root.join("defaults/hyperde/hyperwm.lua.d/lib"));
    assert_eq!(lib(5), root.join("cfg/hyperwm.lua.d/lib"));
    assert_eq!(lib(7), root.join("cfg/hyperwm.lua.d/lib"));
}

#[test]
fn planned_entries() {
    let root = layered_tree("plan-entries");
    write_file(&root.join("cfg/hyperwm.lua.d/lib/helper.lua"), "");
    write_file(&root.join("cfg/other/x.lua"), "");
    let plan = Plan::build(Program::HyperWm, &locations(&root, None, false), None);
    let entry = |rel: &str| plan.is_planned_entry(&root.join(rel));
    assert!(entry("cfg/hyperwm.lua"));
    assert!(entry("cfg/hyperwm.lua.d/00-u.lua"));
    assert!(entry("defaults/hyperwm.lua"));
    assert!(entry("defaults/hyperwm.lua.d/10-d.lua"));
    // The overlay's and other programs' files count even when not planned.
    assert!(entry("defaults/hyperde/hyperwm.lua.d/30-o.lua"));
    assert!(entry("defaults/hyperde/hyperwm.lua"));
    assert!(entry("cfg/hyper-shell.lua"));
    assert!(entry("cfg/hyper-shell.lua.d/00-s.lua"));
    assert!(entry("cfg/hyperde.lua"));
    // Not yet existing top-level files of a module directory, too.
    assert!(entry("cfg/hyperwm.lua.d/99-new.lua"));
    // Helpers and unrelated files do not.
    assert!(!entry("cfg/hyperwm.lua.d/lib/helper.lua"));
    assert!(!entry("cfg/other/x.lua"));
}

#[test]
fn symlinked_module_target_is_a_planned_entry() {
    let root = tmp_dir("plan-entry-link");
    write_file(&root.join("shared/binds.lua"), "");
    make_dir(&root.join("cfg/hyperwm.lua.d"));
    symlink(
        root.join("shared/binds.lua"),
        root.join("cfg/hyperwm.lua.d/10-binds.lua"),
    )
    .unwrap();
    let plan = Plan::build(Program::HyperWm, &locations(&root, None, false), None);
    assert!(plan.is_planned_entry(&root.join("shared/binds.lua")));
}

#[test]
fn other_writable_file_is_refused() {
    let root = tmp_dir("plan-check-file");
    let path = root.join("cfg/hyperde.lua");
    write_file(&path, "");
    assert_eq!(check_file(&path, LayerKind::Main), FileCheck::Ok);
    set_mode(&path, 0o646);
    assert!(matches!(
        check_file(&path, LayerKind::Main),
        FileCheck::Refused(_)
    ));
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    assert_eq!(plan.files.len(), 1);
    assert!(
        matches!(plan.files[0].check, FileCheck::Refused(_)),
        "{:?}",
        plan.files[0].check
    );
    assert!(
        plan.errors().is_empty(),
        "refusals are not discovery errors"
    );
}

#[test]
fn open_directory_without_sticky_bit_is_refused() {
    let root = tmp_dir("plan-check-dir");
    let dir = root.join("cfg/hyperde.lua.d");
    let path = dir.join("10-x.lua");
    write_file(&path, "");
    set_mode(&dir, 0o777);
    let check = check_file(&path, LayerKind::Module);
    assert!(matches!(check, FileCheck::Refused(_)), "{check:?}");
    set_mode(&dir, 0o1777);
    assert_eq!(check_file(&path, LayerKind::Module), FileCheck::Ok);
    set_mode(&dir, 0o755);
}

#[test]
fn open_config_directory_refuses_its_modules_too() {
    // Others could replace the whole module directory of an open $CFG.
    let root = tmp_dir("plan-check-cfg");
    let cfg = root.join("cfg");
    let module = cfg.join("hyperde.lua.d/10-x.lua");
    let main = cfg.join("hyperde.lua");
    write_file(&module, "");
    write_file(&main, "");
    set_mode(&cfg, 0o777);
    for path in [&module, &main] {
        let check = check_file(path, LayerKind::Module);
        assert!(
            matches!(&check, FileCheck::Refused(reason) if reason.contains("without the sticky bit")),
            "{}: {check:?}",
            path.display()
        );
    }
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    assert_eq!(plan.files.len(), 2);
    assert!(
        plan.files
            .iter()
            .all(|f| matches!(f.check, FileCheck::Refused(_))),
        "{:?}",
        plan.files
    );
    set_mode(&cfg, 0o1777);
    assert_eq!(check_file(&module, LayerKind::Module), FileCheck::Ok);
    set_mode(&cfg, 0o755);
    assert_eq!(check_file(&module, LayerKind::Module), FileCheck::Ok);
}

#[test]
fn relative_main_override_is_made_absolute() {
    let root = tmp_dir("plan-relative-override");
    let plan = Plan::build(
        Program::HyperDe,
        &locations(&root, None, false),
        Some(Path::new("relative/my.lua")),
    );
    let main = plan.main_override.as_deref().unwrap();
    assert!(main.is_absolute(), "{}", main.display());
    assert!(main.ends_with("relative/my.lua"), "{}", main.display());
    assert!(plan.files.is_empty());
}

#[test]
fn symlink_into_an_open_directory_is_refused() {
    let root = tmp_dir("plan-check-target");
    let open = root.join("open");
    write_file(&open.join("x.lua"), "");
    set_mode(&open, 0o777);
    make_dir(&root.join("cfg/hyperde.lua.d"));
    let link = root.join("cfg/hyperde.lua.d/10-x.lua");
    symlink(open.join("x.lua"), &link).unwrap();
    assert!(matches!(
        check_file(&link, LayerKind::Module),
        FileCheck::Refused(_)
    ));
    set_mode(&open, 0o755);
    assert_eq!(check_file(&link, LayerKind::Module), FileCheck::Ok);
}

#[test]
fn defaults_with_group_write_are_accepted() {
    let root = tmp_dir("plan-check-defaults");
    let path = root.join("defaults/hyperde.lua");
    write_file(&path, "");
    set_mode(&path, 0o664);
    assert_eq!(check_file(&path, LayerKind::Defaults), FileCheck::Ok);
    set_mode(&path, 0o666);
    assert!(matches!(
        check_file(&path, LayerKind::Defaults),
        FileCheck::Refused(_)
    ));
}

#[cfg(feature = "watch")]
#[test]
fn watch_set_follows_the_program_files() {
    let root = layered_tree("plan-watch");
    write_file(&root.join("shared/real.lua"), "");
    symlink(
        root.join("shared/real.lua"),
        root.join("cfg/hyperwm.lua.d/40-link.lua"),
    )
    .unwrap();
    write_file(&root.join("libs/helper.lua"), "");
    let helper_link = root.join("cfg/hyperwm.lua.d/lib/h.lua");
    make_dir(helper_link.parent().unwrap());
    symlink(root.join("libs/helper.lua"), &helper_link).unwrap();

    let plan = Plan::build(
        Program::HyperWm,
        &locations(&root, Some("hyperde"), false),
        None,
    );
    let set = plan.watch_set(std::slice::from_ref(&helper_link));
    assert_eq!(set.main, root.join("cfg/hyperwm.lua"));
    assert_eq!(set.module_dir, root.join("cfg/hyperwm.lua.d"));
    assert_eq!(
        set.extra_files,
        [
            root.join("shared/real.lua"),
            helper_link.clone(),
            root.join("libs/helper.lua")
        ]
    );
    assert_eq!(
        set.defaults,
        [
            root.join("defaults/hyperwm.lua"),
            root.join("defaults/hyperwm.lua.d"),
            root.join("defaults/hyperde/hyperwm.lua"),
            root.join("defaults/hyperde/hyperwm.lua.d"),
        ]
    );

    let plan = Plan::build(Program::HyperWm, &locations(&root, None, false), None);
    assert_eq!(
        plan.watch_set(&[]).defaults.len(),
        2,
        "no overlay outside HyperDE sessions"
    );
    let _ = std::fs::remove_file(&helper_link);
}
