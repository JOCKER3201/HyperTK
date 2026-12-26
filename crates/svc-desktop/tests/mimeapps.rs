//! HyperTK, no upstream counterpart: `mimeapps.list`, `xdg-terminals.list`
//! and the data the shell's dock reads, over trees under the target's
//! temporary directory. Expected defaults are chosen by hand from the
//! "Association between MIME types and applications" specification, and
//! checked against `gio mime` and `xdg-mime query default` where they exist.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{desktop, scratch, write};
use hypertk_core::XdgDirs;
use hypertk_svc_desktop::applications::application_dirs;
use hypertk_svc_desktop::mimeapps::mimeapps_files;
use hypertk_svc_desktop::native::default_apps_scan;
use hypertk_svc_desktop::terminals::{preferred_terminal, terminal_list_files};
use hypertk_svc_desktop::{
    AppCatalog, MimeApps, MimeAppsList, TerminalChoice, TerminalList, find_program,
};

struct Tree {
    root: PathBuf,
    xdg: XdgDirs,
}

impl Tree {
    fn new(name: &str) -> Tree {
        let root = scratch(name);
        let xdg = XdgDirs {
            home: Some(root.join("home")),
            config_home: Some(root.join("home/.config")),
            data_home: Some(root.join("home/.local/share")),
            config_dirs: vec![root.join("etc1"), root.join("etc2")],
            data_dirs: vec![root.join("usr1/share"), root.join("usr2/share")],
            ..XdgDirs::default()
        };
        Tree { root, xdg }
    }

    fn app(&self, rank: usize, id: &str, extra: &str) {
        let name = id.trim_end_matches(".desktop");
        // `Exec=sh`: GIO and xdg-mime treat an entry whose program is not a
        // file in `PATH` (not even the shell built-in `true`) as not installed.
        write(
            &application_dirs(&self.xdg)[rank].join(id),
            &desktop(name, "sh", extra),
        );
    }

    fn catalog(&self) -> AppCatalog {
        AppCatalog::scan(&application_dirs(&self.xdg), None)
    }

    fn default_for(&self, mime: &str, desktops: &[&str]) -> Option<String> {
        let desktops: Vec<String> = desktops.iter().map(ToString::to_string).collect();
        MimeApps::load(&self.xdg, &desktops).default_for(mime, &self.catalog())
    }

    /// `gio mime <type>`'s default, in a cleared environment pointing into
    /// the tree; `None` when gio is missing (skipped) or names no default.
    fn gio(&self, mime: &str, desktop: Option<&str>) -> Option<Option<String>> {
        let gio = find_program("gio")?;
        let mut command = self.tool(&gio, desktop);
        command.args(["mime", mime]);
        let output = command.output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let first = text.lines().next().unwrap_or_default();
        Some(
            first
                .strip_prefix("Default application for ")
                .and_then(|rest| rest.split_once(": "))
                .map(|(_, id)| id.trim().to_owned()),
        )
    }

    /// `xdg-mime query default <type>`.
    fn xdg_mime(&self, mime: &str) -> Option<Option<String>> {
        let tool = find_program("xdg-mime")?;
        let mut command = self.tool(&tool, None);
        command.args(["query", "default", mime]);
        let output = command.output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Some((!text.is_empty()).then_some(text))
    }

    fn tool(&self, program: &Path, desktop: Option<&str>) -> Command {
        let join = |dirs: &[PathBuf]| std::env::join_paths(dirs).unwrap();
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", common::TEST_PATH)
            .env("HOME", self.xdg.home.as_ref().unwrap())
            .env("XDG_CONFIG_HOME", self.xdg.config_home.as_ref().unwrap())
            .env("XDG_DATA_HOME", self.xdg.data_home.as_ref().unwrap())
            .env("XDG_CONFIG_DIRS", join(&self.xdg.config_dirs))
            .env("XDG_DATA_DIRS", join(&self.xdg.data_dirs))
            .env("LC_ALL", "C");
        if let Some(desktop) = desktop {
            command.env("XDG_CURRENT_DESKTOP", desktop);
        }
        command
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    names(list)
}

#[test]
fn the_files_come_in_precedence_order() {
    let tree = Tree::new("mimeapps-files");
    let root = &tree.root;
    let files = mimeapps_files(&tree.xdg, &names(&["Hyprland", "GNOME"]));
    let expected: Vec<PathBuf> = [
        "home/.config/hyprland-mimeapps.list",
        "home/.config/gnome-mimeapps.list",
        "home/.config/mimeapps.list",
        "etc1/hyprland-mimeapps.list",
        "etc1/gnome-mimeapps.list",
        "etc1/mimeapps.list",
        "etc2/hyprland-mimeapps.list",
        "etc2/gnome-mimeapps.list",
        "etc2/mimeapps.list",
        "home/.local/share/applications/hyprland-mimeapps.list",
        "home/.local/share/applications/gnome-mimeapps.list",
        "home/.local/share/applications/mimeapps.list",
        "usr1/share/applications/hyprland-mimeapps.list",
        "usr1/share/applications/gnome-mimeapps.list",
        "usr1/share/applications/mimeapps.list",
        "usr2/share/applications/hyprland-mimeapps.list",
        "usr2/share/applications/gnome-mimeapps.list",
        "usr2/share/applications/mimeapps.list",
    ]
    .iter()
    .map(|path| root.join(path))
    .collect();
    assert_eq!(files, expected);
    // No desktops: only the general files.
    let plain = mimeapps_files(&tree.xdg, &[]);
    assert_eq!(plain.len(), 6);
    assert_eq!(plain[0], root.join("home/.config/mimeapps.list"));
}

#[test]
fn a_list_is_parsed_by_group() {
    let list = MimeAppsList::parse(
        "# comment\n[Default Applications]\nText/HTML = a.desktop; b.desktop;\nimage/png=c\n\
         text/html=ignored.desktop\n\n[Added Associations]\ntext/plain=d.desktop;;e.desktop\n\
         [Removed Associations]\ntext/plain=f.desktop;\n[Unknown Group]\ntext/plain=g.desktop\n\
         broken line\n",
    );
    let get = |map: &BTreeMap<String, Vec<String>>, key: &str| map.get(key).cloned();
    // MIME types are lowercased; ids keep their `.desktop` (added when
    // absent); a repeated key keeps its first line.
    assert_eq!(
        get(&list.default_applications, "text/html"),
        Some(strings(&["a.desktop", "b.desktop"]))
    );
    assert_eq!(
        get(&list.default_applications, "image/png"),
        Some(strings(&["c.desktop"]))
    );
    assert_eq!(
        get(&list.added_associations, "text/plain"),
        Some(strings(&["d.desktop", "e.desktop"]))
    );
    assert_eq!(
        get(&list.removed_associations, "text/plain"),
        Some(strings(&["f.desktop"]))
    );
    assert_eq!(list.default_applications.len(), 2);
    assert_eq!(list.added_associations.len(), 1);
    assert_eq!(MimeAppsList::parse(""), MimeAppsList::default());
}

fn defaults_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    for id in ["a.desktop", "b.desktop", "c.desktop"] {
        tree.app(1, id, "MimeType=text/html;");
    }
    // The user's file prefers an application that is not installed, then b.
    write(
        &tree.root.join("home/.config/mimeapps.list"),
        "[Default Applications]\ntext/html=missing.desktop;b.desktop;a.desktop;\n\
         text/plain=b.desktop\n",
    );
    // A system file: lower than the user's, higher than the data directories'.
    write(
        &tree.root.join("etc1/mimeapps.list"),
        "[Default Applications]\ntext/html=a.desktop\nimage/png=c.desktop\nvideo/mp4=a.desktop\n",
    );
    // The deprecated files in the data directories.
    write(
        &tree
            .root
            .join("home/.local/share/applications/mimeapps.list"),
        "[Default Applications]\nvideo/mp4=c.desktop\naudio/flac=c.desktop\n",
    );
    write(
        &tree.root.join("usr1/share/applications/mimeapps.list"),
        "[Default Applications]\naudio/ogg=b.desktop\naudio/flac=a.desktop\n",
    );
    // A desktop-specific file beats the general one in the same directory.
    write(
        &tree.root.join("home/.config/hyprland-mimeapps.list"),
        "[Default Applications]\ntext/plain=a.desktop\n",
    );
    tree
}

#[test]
fn defaults_follow_the_files_precedence() {
    let tree = defaults_tree("mimeapps-defaults");
    let default = |mime: &str, desktops: &[&str]| tree.default_for(mime, desktops);
    // The first installed id of the most important file that names the type.
    assert_eq!(default("text/html", &[]).as_deref(), Some("b.desktop"));
    assert_eq!(default("image/png", &[]).as_deref(), Some("c.desktop"));
    // The configuration directories come before the deprecated data files.
    assert_eq!(default("video/mp4", &[]).as_deref(), Some("a.desktop"));
    assert_eq!(default("audio/flac", &[]).as_deref(), Some("c.desktop"));
    assert_eq!(default("audio/ogg", &[]).as_deref(), Some("b.desktop"));
    // The desktop-specific file only counts in that desktop.
    assert_eq!(default("text/plain", &[]).as_deref(), Some("b.desktop"));
    assert_eq!(
        default("text/plain", &["Hyprland"]).as_deref(),
        Some("a.desktop")
    );
    assert_eq!(
        default("text/plain", &["Other"]).as_deref(),
        Some("b.desktop")
    );
    // MIME types are compared in lower case.
    assert_eq!(
        default("TEXT/Plain", &["Hyprland"]).as_deref(),
        Some("a.desktop")
    );
    // No default and no association: none.
    assert_eq!(default("application/x-unknown", &[]), None);
}

#[test]
fn defaults_agree_with_gio() {
    let tree = defaults_tree("mimeapps-gio");
    let Some(_) = find_program("gio") else {
        eprintln!("skipped: gio is not installed");
        return;
    };
    for (mime, desktop) in [
        ("text/html", None),
        ("image/png", None),
        ("video/mp4", None),
        ("audio/flac", None),
        ("audio/ogg", None),
        ("text/plain", None),
        ("text/plain", Some("Hyprland")),
        ("text/plain", Some("GNOME")),
    ] {
        let desktops: Vec<&str> = desktop.into_iter().collect();
        let ours = tree.default_for(mime, &desktops);
        let theirs = tree.gio(mime, desktop).expect("gio ran");
        assert_eq!(ours, theirs, "gio mime {mime} in {desktop:?}");
    }
}

#[test]
fn defaults_agree_with_xdg_mime() {
    // The generic `xdg-mime` script (xdg-utils 1.2) reads the user's
    // `mimeapps.list` only, needs the `;` after the last id, and answers the
    // last installed id of a list: the lists here name one installed
    // application each.
    let tree = Tree::new("mimeapps-xdg-mime");
    if find_program("xdg-mime").is_none() {
        eprintln!("skipped: xdg-mime is not installed");
        return;
    }
    tree.app(1, "b.desktop", "");
    tree.app(1, "c.desktop", "");
    write(
        &tree.root.join("home/.config/mimeapps.list"),
        "[Default Applications]\nimage/png=c.desktop;\ntext/plain=missing.desktop;b.desktop;\n\
         text/html=b.desktop;missing.desktop;\n",
    );
    for (mime, expected) in [
        ("image/png", Some("c.desktop")),
        ("text/plain", Some("b.desktop")),
        ("audio/ogg", None),
    ] {
        let ours = tree.default_for(mime, &[]);
        assert_eq!(ours.as_deref(), expected, "{mime}");
        assert_eq!(
            tree.xdg_mime(mime),
            Some(ours),
            "xdg-mime query default {mime}"
        );
    }
}

#[test]
fn ids_match_case_insensitively_and_hidden_entries_are_not_installed() {
    let tree = Tree::new("mimeapps-ids");
    tree.app(1, "firefox.desktop", "");
    tree.app(1, "other.desktop", "");
    tree.app(0, "gone.desktop", "Hidden=true");
    tree.app(1, "gone.desktop", "");
    write(
        &tree.root.join("home/.config/mimeapps.list"),
        "[Default Applications]\ntext/html=Firefox.desktop\napplication/x-a=gone.desktop;other.desktop\n",
    );
    assert_eq!(
        tree.default_for("text/html", &[]).as_deref(),
        Some("firefox.desktop")
    );
    assert_eq!(
        tree.default_for("application/x-a", &[]).as_deref(),
        Some("other.desktop")
    );
}

#[test]
fn associations_are_added_declared_and_removed() {
    let tree = Tree::new("mimeapps-associations");
    let foo = "MimeType=text/x-foo;";
    tree.app(1, "p.desktop", foo);
    tree.app(1, "r.desktop", foo);
    tree.app(1, "s.desktop", foo);
    tree.app(2, "q.desktop", foo);
    tree.app(2, "t.desktop", "MimeType=text/x-bar;");
    tree.app(2, "u.desktop", "MimeType=TEXT/X-FOO;");
    // Added in the user's file; removed by a less important file's group
    // (which cannot remove what a more important file adds).
    write(
        &tree.root.join("home/.config/mimeapps.list"),
        "[Added Associations]\ntext/x-foo=q.desktop;t.desktop;missing.desktop;\n\
         [Removed Associations]\ntext/x-foo=s.desktop\n",
    );
    write(
        &tree.root.join("etc1/mimeapps.list"),
        "[Added Associations]\ntext/x-foo=s.desktop;r.desktop\n\
         [Removed Associations]\ntext/x-foo=q.desktop;r.desktop\n",
    );
    let catalog = tree.catalog();
    let apps = MimeApps::load(&tree.xdg, &[]);
    // q and t are added by the user; p, s (removed by the user), r (removed
    // by etc1, which also added it itself: a file's own removal counts), u
    // by directory rank then id.
    assert_eq!(
        apps.associations("text/x-foo", &catalog),
        ["q.desktop", "t.desktop", "p.desktop", "u.desktop"]
    );
    assert_eq!(apps.associations("text/x-bar", &catalog), ["t.desktop"]);
    assert!(apps.associations("text/x-none", &catalog).is_empty());
    // No default listed: the first association is the default.
    assert_eq!(
        apps.default_for("text/x-foo", &catalog).as_deref(),
        Some("q.desktop")
    );
    // A default naming an app a more important file removed is skipped.
    write(
        &tree.root.join("etc2/mimeapps.list"),
        "[Default Applications]\ntext/x-foo=r.desktop;p.desktop\n",
    );
    let apps = MimeApps::load(&tree.xdg, &[]);
    assert_eq!(
        apps.default_for("text/x-foo", &catalog).as_deref(),
        Some("p.desktop")
    );
}

#[test]
fn associations_without_added_lists_go_by_rank_then_id() {
    let tree = Tree::new("mimeapps-rank");
    for (rank, id) in [
        (2, "a.desktop"),
        (1, "z.desktop"),
        (1, "m.desktop"),
        (0, "y.desktop"),
    ] {
        tree.app(rank, id, "MimeType=x/y;");
    }
    let apps = MimeApps::load(&tree.xdg, &[]);
    let catalog = tree.catalog();
    assert_eq!(
        apps.associations("x/y", &catalog),
        ["y.desktop", "m.desktop", "z.desktop", "a.desktop"]
    );
    assert_eq!(
        apps.default_for("x/y", &catalog).as_deref(),
        Some("y.desktop")
    );
}

// xdg-terminals.list

#[test]
fn a_terminal_list_is_parsed() {
    let list = TerminalList::parse(
        "# comment\n\n/some/directive\nkitty.desktop\nfoot:new-window\n+alacritty.desktop\n\
         -xterm.desktop\n  wezterm.desktop  \n-:\n",
    );
    assert_eq!(
        list.chosen,
        [
            ("kitty.desktop".to_owned(), None),
            ("foot.desktop".to_owned(), Some("new-window".to_owned())),
            ("wezterm.desktop".to_owned(), None),
        ]
    );
    assert_eq!(
        list.marks,
        [('+', "alacritty.desktop"), ('-', "xterm.desktop")]
            .map(|(mark, id)| (id.to_owned(), mark))
    );
}

#[test]
fn terminal_files_come_in_order() {
    let tree = Tree::new("terminals-files");
    let files = terminal_list_files(&tree.xdg, &names(&["Hyprland"]));
    let expected: Vec<PathBuf> = [
        "home/.config/hyprland-xdg-terminals.list",
        "home/.config/xdg-terminals.list",
        "etc1/hyprland-xdg-terminals.list",
        "etc1/xdg-terminals.list",
        "etc2/hyprland-xdg-terminals.list",
        "etc2/xdg-terminals.list",
        "usr1/share/xdg-terminal-exec/hyprland-xdg-terminals.list",
        "usr1/share/xdg-terminal-exec/xdg-terminals.list",
        "usr2/share/xdg-terminal-exec/hyprland-xdg-terminals.list",
        "usr2/share/xdg-terminal-exec/xdg-terminals.list",
    ]
    .iter()
    .map(|path| tree.root.join(path))
    .collect();
    assert_eq!(files, expected);
}

fn terminal(tree: &Tree, id: &str, extra: &str) {
    tree.app(
        1,
        id,
        &format!("Categories=System;TerminalEmulator;\n{extra}"),
    );
}

fn choice(id: &str, action: Option<&str>, exec_arg: &str) -> TerminalChoice {
    TerminalChoice {
        id: id.to_owned(),
        action: action.map(ToOwned::to_owned),
        exec_arg: exec_arg.to_owned(),
    }
}

#[test]
fn the_preferred_terminal() {
    let tree = Tree::new("terminals-preferred");
    terminal(&tree, "foot.desktop", "");
    terminal(&tree, "kitty.desktop", "X-TerminalArgExec=--\n");
    terminal(&tree, "alacritty.desktop", "X-TerminalArgExec=\n");
    terminal(&tree, "xterm.desktop", "");
    tree.app(1, "editor.desktop", "Categories=Utility;");
    let catalog = tree.catalog();
    let desktops = names(&["Hyprland"]);
    let preferred = || preferred_terminal(&catalog, &tree.xdg, &desktops);

    // Without a list, the installed terminals by id.
    assert_eq!(preferred(), Some(choice("alacritty.desktop", None, "")));

    // The system default list; the user's list is more important.
    write(
        &tree
            .root
            .join("usr1/share/xdg-terminal-exec/xdg-terminals.list"),
        "xterm.desktop\n",
    );
    assert_eq!(preferred(), Some(choice("xterm.desktop", None, "-e")));
    write(
        &tree.root.join("home/.config/xdg-terminals.list"),
        "notinstalled.desktop\neditor.desktop\nkitty.desktop:new-window\nfoot.desktop\n",
    );
    // An id that is not installed, or not a terminal, is skipped; the action
    // and the terminal's own `X-TerminalArgExec` come with the choice.
    assert_eq!(
        preferred(),
        Some(choice("kitty.desktop", Some("new-window"), "--"))
    );
    // A desktop-specific list beats the general one.
    write(
        &tree.root.join("home/.config/hyprland-xdg-terminals.list"),
        "foot.desktop\n",
    );
    assert_eq!(preferred(), Some(choice("foot.desktop", None, "-e")));
    // ...but only in that desktop.
    assert_eq!(
        preferred_terminal(&catalog, &tree.xdg, &names(&["GNOME"])),
        Some(choice("kitty.desktop", Some("new-window"), "--"))
    );
}

#[test]
fn the_fallback_terminal_honours_marks_and_visibility() {
    let tree = Tree::new("terminals-fallback");
    terminal(&tree, "a.desktop", "");
    terminal(&tree, "b.desktop", "");
    terminal(&tree, "c.desktop", "");
    terminal(&tree, "hidden.desktop", "Hidden=true");
    terminal(&tree, "other-de.desktop", "OnlyShowIn=GNOME;");
    let catalog = tree.catalog();
    let desktops = names(&["Hyprland"]);
    let id = |desktops: &[String]| {
        preferred_terminal(&catalog, &tree.xdg, desktops).map(|choice| choice.id)
    };
    assert_eq!(id(&desktops).as_deref(), Some("a.desktop"));
    assert_eq!(id(&names(&["GNOME"])).as_deref(), Some("a.desktop"));
    // `-` leaves a terminal out of the fallback; the first mark decides.
    write(
        &tree.root.join("home/.config/xdg-terminals.list"),
        "-a.desktop\n+b.desktop\n",
    );
    write(
        &tree.root.join("etc1/xdg-terminals.list"),
        "+a.desktop\n-b.desktop\n+c.desktop\n",
    );
    assert_eq!(id(&desktops).as_deref(), Some("b.desktop"));
    write(
        &tree.root.join("home/.config/xdg-terminals.list"),
        "-a.desktop\n-b.desktop\n",
    );
    assert_eq!(id(&desktops).as_deref(), Some("c.desktop"));
    write(
        &tree.root.join("home/.config/xdg-terminals.list"),
        "-a.desktop\n-b.desktop\n-c.desktop\n",
    );
    assert_eq!(id(&desktops), None);
}

// The data the dock reads

/// The text of `READ_SCRIPT` of the QML shell's DockDefaults, which these
/// files replace (restated here as the reference): the readable files of its
/// arguments as `\x1eF<path>\x1f<text>`, and after `--`, each directory's
/// desktop files as `\x1eD<path>\x1f<MimeType line>`.
const READ_SCRIPT: &str = concat!(
    r#"dirs=; for arg; do if [ "$arg" = "--" ]; then dirs=1; elif [ -z "$dirs" ]; then "#,
    r#"if [ -f "$arg" ] && [ -r "$arg" ]; then printf "\036F%s\037" "$arg"; cat -- "$arg"; fi; "#,
    r#"elif [ -d "$arg/applications" ]; then find -L "$arg/applications" -name "*.desktop" -type f "#,
    r#"-exec awk 'FNR == 1 { printf "\036D%s\037", FILENAME } /^MimeType=/ { print }' {} + 2> /dev/null; "#,
    r#"fi; done; exit 0"#
);

type ScriptFiles = BTreeMap<String, String>;
type ScriptDesktops = Vec<(String, Vec<String>)>;

/// What `splitOutput` makes of the script's output.
fn run_read_script(tree: &Tree, desktops: &[String]) -> (ScriptFiles, ScriptDesktops) {
    let mut args: Vec<PathBuf> = mimeapps_files(&tree.xdg, desktops);
    args.extend(terminal_list_files(&tree.xdg, desktops));
    let mut command = Command::new("sh");
    command
        .env_clear()
        .env("PATH", common::TEST_PATH)
        .arg("-c")
        .arg(READ_SCRIPT)
        .arg("sh")
        .args(&args)
        .arg("--");
    command.args(tree.xdg.data_search_path());
    let output = command.output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let mut files = ScriptFiles::new();
    let mut found = ScriptDesktops::new();
    for record in text.split('\u{1e}') {
        let Some(end) = record.find('\u{1f}') else {
            continue;
        };
        let (path, body) = (&record[1..end], &record[end + 1..]);
        match record.as_bytes()[0] {
            b'F' => {
                files.insert(path.to_owned(), body.to_owned());
            }
            b'D' => {
                let line = body
                    .split('\n')
                    .find(|entry| entry.starts_with("MimeType="))
                    .unwrap_or("");
                let mimes = line["MimeType=".len().min(line.len())..]
                    .split(';')
                    .map(|mime| mime.trim().to_lowercase())
                    .filter(|mime| !mime.is_empty())
                    .collect();
                found.push((path.to_owned(), mimes));
            }
            _ => {}
        }
    }
    (files, found)
}

fn scan_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.app(0, "mine.desktop", "MimeType=text/html;X-Weird/Type;;\n");
    tree.app(1, "a.desktop", "MimeType=text/html;image/png;");
    tree.app(1, "none.desktop", "");
    tree.app(1, "sub/nested.desktop", "MimeType=inode/directory;");
    tree.app(2, "a.desktop", "MimeType=text/plain;");
    tree.app(
        2,
        "spaced.desktop",
        "MimeType= text/csv ; text/tab-separated-values;\n",
    );
    write(&application_dirs(&tree.xdg)[2].join("empty.desktop"), "");
    write(
        &application_dirs(&tree.xdg)[2].join("notes.txt"),
        "MimeType=a/b;\n",
    );
    write(
        &tree.root.join("home/.config/mimeapps.list"),
        "[Default Applications]\ntext/html=a.desktop\n",
    );
    write(
        &tree.root.join("home/.config/hyprland-mimeapps.list"),
        "[Default Applications]\ntext/plain=mine.desktop\n",
    );
    write(
        &tree
            .root
            .join("usr1/share/xdg-terminal-exec/xdg-terminals.list"),
        "foot.desktop\n",
    );
    // A directory where a list should be, and an unreadable list.
    std::fs::create_dir_all(tree.root.join("etc1/mimeapps.list")).unwrap();
    tree
}

#[test]
fn the_scan_equals_the_scripts_output() {
    let tree = scan_tree("mimeapps-scan");
    let desktops = names(&["Hyprland"]);
    let scan = default_apps_scan(&tree.xdg, &desktops);
    let (files, desktop_files) = run_read_script(&tree, &desktops);

    let ours: BTreeMap<String, String> = scan
        .files
        .iter()
        .map(|(path, text)| (path.to_string_lossy().into_owned(), text.clone()))
        .collect();
    assert_eq!(ours, files);
    assert_eq!(ours.len(), 3, "{ours:?}");

    // `find` lists directory by directory in no promised order: compare per
    // data directory, as sets, and check that ours is by directory then path.
    let rank = |path: &str| {
        tree.xdg
            .data_search_path()
            .iter()
            .position(|dir| Path::new(path).starts_with(dir))
            .unwrap()
    };
    let key = |path: &PathBuf| {
        (
            rank(&path.to_string_lossy()),
            path.as_os_str().as_bytes().to_vec(),
        )
    };
    let sorted = scan
        .desktop_files
        .windows(2)
        .all(|pair| key(&pair[0].0) <= key(&pair[1].0));
    assert!(sorted, "{:?}", scan.desktop_files);
    let ours: BTreeSet<(String, Vec<String>)> = scan
        .desktop_files
        .iter()
        .map(|(path, mimes)| (path.to_string_lossy().into_owned(), mimes.clone()))
        .collect();
    let theirs: BTreeSet<(String, Vec<String>)> = desktop_files.into_iter().collect();
    assert_eq!(ours, theirs);
    assert_eq!(ours.len(), 6);
    assert!(ours.iter().any(|(path, mimes)| {
        path.ends_with("spaced.desktop") && mimes == &["text/csv", "text/tab-separated-values"]
    }));
    assert!(ours.iter().any(|(path, mimes)| {
        path.ends_with("mine.desktop") && mimes == &["text/html", "x-weird/type"]
    }));
}

/// The shell's resolution of the default application for a MIME type
/// (`dock::default_apps::resolve`, restated): the apps are the shown
/// entries, the files and lists come from the scan. `None` also where the
/// shell would not choose (several candidates in the best directory).
fn shell_default(tree: &Tree, desktops: &[String], mime: &str) -> Option<String> {
    let catalog = tree.catalog();
    let shown: Vec<String> = catalog
        .visible(desktops, Some(common::TEST_PATH.as_ref()))
        .iter()
        .map(|entry| entry.id.trim_end_matches(".desktop").to_owned())
        .collect();
    let installed = |id: &str| -> Option<String> {
        shown
            .iter()
            .find(|own| own.as_str() == id)
            .or_else(|| {
                shown
                    .iter()
                    .find(|own| own.to_lowercase() == id.to_lowercase())
            })
            .cloned()
    };
    let scan = default_apps_scan(&tree.xdg, desktops);
    let texts: Vec<String> = mimeapps_files(&tree.xdg, desktops)
        .iter()
        .filter_map(|path| scan.files.get(path).cloned())
        .collect();
    // The first line of the key in the group, ids without `.desktop`.
    let list = |text: &str, group: &str| -> Vec<String> {
        let mut current = "";
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                current = line;
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if current == group && key.trim().to_lowercase() == mime.to_lowercase() {
                return value
                    .split(';')
                    .map(|id| id.trim().trim_end_matches(".desktop").to_owned())
                    .filter(|id| !id.is_empty())
                    .collect();
            }
        }
        Vec::new()
    };
    for text in &texts {
        if let Some(app) = list(text, "[Default Applications]")
            .iter()
            .find_map(|id| installed(id))
        {
            return Some(format!("{app}.desktop"));
        }
    }
    let removed: BTreeSet<String> = texts
        .iter()
        .flat_map(|text| list(text, "[Removed Associations]"))
        .filter_map(|id| installed(&id))
        .collect();
    for text in &texts {
        let added = list(text, "[Added Associations]");
        if let Some(app) = added
            .iter()
            .filter_map(|id| installed(id))
            .find(|app| !removed.contains(app))
        {
            return Some(format!("{app}.desktop"));
        }
    }
    let dirs = application_dirs(&tree.xdg);
    // Each app's own file is the one of its most important directory.
    let mut best: BTreeMap<String, usize> = BTreeMap::new();
    let mut able: Vec<(usize, String)> = Vec::new();
    for (path, mimes) in &scan.desktop_files {
        let Some((rank, dir)) = dirs
            .iter()
            .enumerate()
            .find(|(_, dir)| path.starts_with(dir))
        else {
            continue;
        };
        let relative = path
            .strip_prefix(dir)
            .unwrap()
            .to_string_lossy()
            .replace('/', "-");
        let Some(app) = installed(relative.trim_end_matches(".desktop")) else {
            continue;
        };
        if best.get(&app).is_none_or(|known| rank < *known) {
            best.insert(app.clone(), rank);
        }
        if mimes.iter().any(|own| own == &mime.to_lowercase()) && !removed.contains(&app) {
            able.push((rank, app));
        }
    }
    let top = able.iter().map(|(rank, _)| *rank).min()?;
    let first: BTreeSet<&String> = able
        .iter()
        .filter(|(rank, app)| *rank == top && best.get(app) == Some(&top))
        .map(|(_, app)| app)
        .collect();
    (first.len() == 1).then(|| format!("{}.desktop", first.iter().next().unwrap()))
}

#[test]
fn defaults_equal_the_shells_resolution() {
    let tree = scan_tree("mimeapps-shell");
    let desktops = names(&["Hyprland"]);
    let apps = MimeApps::load(&tree.xdg, &desktops);
    let catalog = tree.catalog();
    for mime in [
        "text/html",
        "text/plain",
        "image/png",
        "inode/directory",
        "text/csv",
        "x-weird/type",
        "audio/none",
    ] {
        let ours = apps.default_for(mime, &catalog);
        match shell_default(&tree, &desktops, mime) {
            Some(theirs) => assert_eq!(ours, Some(theirs), "{mime}"),
            // Where the shell chooses none for want of a default and of a
            // single candidate, the specification's answer is the first
            // association: the contract's `default_for` returns that.
            None => {
                let first = apps.associations(mime, &catalog).into_iter().next();
                assert_eq!(ours, first, "{mime}");
            }
        }
    }
    // The ambiguous case is the one that differs: `a.desktop` of usr1 and
    // `mine.desktop` of home list text/html, but a default names `a`.
    assert_eq!(
        apps.default_for("text/html", &catalog).as_deref(),
        Some("a.desktop")
    );
}
