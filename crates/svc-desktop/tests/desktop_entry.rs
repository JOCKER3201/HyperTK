//! HyperTK, no upstream counterpart: desktop entry parsing, written from the
//! Desktop Entry Specification 1.5 (its examples and rules).

mod common;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use hypertk_svc_desktop::desktop_entry::desktop_file_id;
use hypertk_svc_desktop::exec::{ExecArg, ExecContext, ExecPiece, FieldCode};
use hypertk_svc_desktop::{
    DesktopEntry, EntryKind, ExecError, ExecLine, KeyFile, Locale, ParseError, find_program,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load(name: &str, locale: Option<&str>) -> DesktopEntry {
    let locale = locale.and_then(Locale::parse);
    let path = fixture(name);
    DesktopEntry::load(&path, "fixture.desktop", locale.as_ref()).unwrap()
}

fn parse(text: &str) -> Result<DesktopEntry, ParseError> {
    DesktopEntry::parse(text, "t.desktop", Path::new("/t/t.desktop"), None)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

// Key file syntax

#[test]
fn key_file_syntax() {
    let file = KeyFile::parse(
        "# comment\n\n[Desktop Entry]\nName = Spaced Out \nExec=a=b\n  # indented comment\n\
         [Other]\nKey=1\n[Desktop Entry]\nExtra=2\nName=ignored second\n",
    )
    .unwrap();
    // Spaces around `=` are ignored; the value may hold `=`.
    assert_eq!(file.raw("Desktop Entry", "Name"), Some("Spaced Out"));
    assert_eq!(file.raw("Desktop Entry", "Exec"), Some("a=b"));
    // A repeated group merges, a repeated key keeps its first value.
    assert_eq!(file.raw("Desktop Entry", "Extra"), Some("2"));
    assert_eq!(file.raw("Desktop Entry", "Name"), Some("Spaced Out"));
    assert_eq!(file.groups.len(), 2);
    assert_eq!(file.raw("Other", "Key"), Some("1"));
    assert_eq!(file.raw("Other", "Missing"), None);
}

#[test]
fn key_file_accepts_crlf_and_a_byte_order_mark() {
    let file = KeyFile::parse("\u{feff}[Desktop Entry]\r\nName=Dos\r\nExec=true\r\n").unwrap();
    assert_eq!(file.raw("Desktop Entry", "Name"), Some("Dos"));
    assert_eq!(file.raw("Desktop Entry", "Exec"), Some("true"));
}

#[test]
fn key_file_errors() {
    assert_eq!(
        KeyFile::parse("[Desktop Entry]\nName=A\nnot a line\n"),
        Err(ParseError::Syntax { line: 3 })
    );
    assert_eq!(
        KeyFile::parse("[Desktop Entry\nName=A\n"),
        Err(ParseError::Syntax { line: 1 })
    );
    assert_eq!(KeyFile::parse("[]\n"), Err(ParseError::Syntax { line: 1 }));
    // Key names are `[A-Za-z0-9-]`, with an optional `[locale]`.
    for bad in [
        "Na_me=1",
        "=1",
        "Name[=1",
        "Name[]=1",
        "Na me=1",
        "Name[de=1",
    ] {
        assert_eq!(
            KeyFile::parse(&format!("[Desktop Entry]\n{bad}\n")),
            Err(ParseError::Syntax { line: 2 }),
            "{bad}"
        );
    }
    assert_eq!(
        KeyFile::parse("Name=A\n[Desktop Entry]\n"),
        Err(ParseError::KeyOutsideGroup { line: 1 })
    );
    assert_eq!(KeyFile::parse(""), Err(ParseError::MissingMainGroup));
    assert_eq!(
        KeyFile::parse("[Other]\nA=1\n[Desktop Entry]\nB=2\n"),
        Err(ParseError::MissingMainGroup)
    );
}

#[test]
fn string_escapes() {
    let file = KeyFile::parse(
        "[Desktop Entry]\nA=one\\stwo\\nthree\\tfour\\rfive\\\\six\nB=\\q\\;\\\nC=trailing\\\n",
    )
    .unwrap();
    assert_eq!(
        file.string("Desktop Entry", "A").unwrap(),
        "one two\nthree\tfour\rfive\\six"
    );
    // An unknown escape keeps both characters; so does a lone backslash.
    assert_eq!(file.string("Desktop Entry", "B").unwrap(), "\\q\\;\\");
    assert_eq!(file.string("Desktop Entry", "C").unwrap(), "trailing\\");
}

#[test]
fn lists() {
    let file = KeyFile::parse(
        "[Desktop Entry]\nA=a;b;c;\nB=a;;b\nC=a\\;b;c\nD=x\\\\;y\nE=\nF=;;\nG=a\\sb;c\\nd\nH=one\n",
    )
    .unwrap();
    let list = |key| file.string_list("Desktop Entry", key).unwrap();
    assert_eq!(list("A"), ["a", "b", "c"]);
    assert_eq!(list("B"), ["a", "b"]);
    // `\;` is a literal `;`; `\\` followed by `;` ends the item.
    assert_eq!(list("C"), ["a;b", "c"]);
    assert_eq!(list("D"), ["x\\", "y"]);
    assert!(list("E").is_empty());
    assert!(list("F").is_empty());
    assert_eq!(list("G"), ["a b", "c\nd"]);
    assert_eq!(list("H"), ["one"]);
    assert_eq!(file.string_list("Desktop Entry", "Missing"), None);
}

#[test]
fn booleans_are_exactly_true_and_false() {
    let file =
        KeyFile::parse("[Desktop Entry]\nA=true\nB=false\nC=True\nD=1\nE=yes\nF=\n").unwrap();
    let flag = |key| file.boolean("Desktop Entry", key);
    assert_eq!(flag("A"), Some(true));
    assert_eq!(flag("B"), Some(false));
    for bad in ["C", "D", "E", "F", "Missing"] {
        assert_eq!(flag(bad), None, "{bad}");
    }
}

// Localised keys

#[test]
fn localised_names_follow_the_specifications_order() {
    // `LC_MESSAGES=sr_YU@Latn` matches `sr_YU@Latn`, `sr_YU`, `sr@Latn`, `sr`.
    let name = |locale| load("valid/full.desktop", Some(locale)).name;
    assert_eq!(name("sr_YU.UTF-8@Latn"), "Uredjivac (YU)");
    assert_eq!(name("sr_YU"), "Уређивач (YU)");
    assert_eq!(name("sr@Latn"), "Uredjivac");
    assert_eq!(name("sr"), "Uređivač");
    // A country without its own key falls back to the language; the
    // encoding never takes part.
    assert_eq!(name("sr_RS.UTF-8"), "Uređivač");
    assert_eq!(name("de_AT.UTF-8"), "Texteditor (Österreich)");
    assert_eq!(name("de_DE"), "Texteditor");
    assert_eq!(name("de"), "Texteditor");
    // No key for the locale: the plain one.
    assert_eq!(name("fr_FR"), "Text Editor");
    assert_eq!(load("valid/full.desktop", None).name, "Text Editor");
    assert_eq!(load("valid/full.desktop", Some("C")).name, "Text Editor");
}

#[test]
fn localised_lists_and_other_keys() {
    let german = load("valid/full.desktop", Some("de_DE.UTF-8"));
    assert_eq!(german.keywords, ["Text", "Editor", "Bearbeiten"]);
    assert_eq!(german.comment.as_deref(), Some("Textdateien bearbeiten"));
    assert_eq!(german.actions[0].name, "Neues Fenster");
    let plain = load("valid/full.desktop", None);
    assert_eq!(plain.keywords, ["text", "editor"]);
    // `\;` stays in a string value: only lists treat it as an escape.
    assert_eq!(
        plain.comment.as_deref(),
        Some("Edit text files; with semicolons\\; kept")
    );
    assert_eq!(plain.actions[0].name, "New Window");
}

// Desktop entries

#[test]
fn a_full_entry() {
    let entry = load("valid/full.desktop", None);
    assert_eq!(entry.id, "fixture.desktop");
    assert_eq!(entry.kind, EntryKind::Application);
    assert_eq!(entry.generic_name.as_deref(), Some("Editor"));
    assert_eq!(entry.icon.as_deref(), Some("accessories-text-editor"));
    assert_eq!(entry.try_exec.as_deref(), Some("sh"));
    assert_eq!(entry.exec.as_deref(), Some("sh -c \"exit 0\" %F"));
    assert_eq!(entry.working_dir.as_deref(), Some(Path::new("/tmp")));
    assert!(!entry.terminal && !entry.no_display && !entry.hidden);
    assert_eq!(entry.startup_notify, Some(true));
    assert_eq!(entry.startup_wm_class.as_deref(), Some("TextEditor"));
    assert_eq!(entry.mime_types, ["text/plain", "text/x-c"]);
    assert_eq!(entry.categories, ["Utility", "TextEditor"]);
    assert!(!entry.prefers_non_default_gpu && !entry.single_main_window);
    assert!(entry.only_show_in.is_empty() && entry.not_show_in.is_empty());
    let ids: Vec<&str> = entry
        .actions
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    assert_eq!(ids, ["new-window", "private"]);
    assert_eq!(
        entry.action("private").unwrap().exec.as_deref(),
        Some("sh -c \"exit 0\" --private")
    );
    assert!(entry.action("missing").is_none());
    // `raw` keeps every key of the main group as written.
    assert_eq!(entry.raw["Name[de]"], "Texteditor");
    assert_eq!(entry.raw["Actions"], "new-window;private;");
    assert_eq!(entry.raw["Version"], "1.5");
}

#[test]
fn escapes_in_an_entry() {
    let entry = load("valid/escapes.desktop", None);
    assert_eq!(entry.name, "Escapes and\\more");
    assert_eq!(
        entry.comment.as_deref(),
        Some("line\none\ttab\rreturn \\q unknown")
    );
    assert_eq!(entry.only_show_in, ["GNOME", "KDE"]);
}

#[test]
fn other_types() {
    let link = load("valid/link.desktop", None);
    assert_eq!(link.kind, EntryKind::Link);
    assert_eq!(link.url.as_deref(), Some("https://example.org/"));
    let directory = load("valid/directory.directory", None);
    assert_eq!(directory.kind, EntryKind::Directory);
    let dbus = load("valid/org.example.DBus.desktop", None);
    assert!(dbus.dbus_activatable);
    assert_eq!(dbus.exec, None);
    let other = parse("[Desktop Entry]\nType=Widget\nName=W\n").unwrap();
    assert_eq!(other.kind, EntryKind::Other("Widget".to_owned()));
}

#[test]
fn required_keys() {
    let error = |name: &str| {
        let path = fixture(&format!("invalid/{name}.desktop"));
        let text = std::fs::read_to_string(path).unwrap();
        parse(&text).unwrap_err()
    };
    assert_eq!(
        error("key-before-group"),
        ParseError::KeyOutsideGroup { line: 2 }
    );
    assert_eq!(error("bad-line"), ParseError::Syntax { line: 5 });
    assert_eq!(error("no-main-group"), ParseError::MissingMainGroup);
    assert_eq!(error("missing-name"), ParseError::MissingKey("Name"));
    assert_eq!(error("missing-type"), ParseError::MissingKey("Type"));
    assert_eq!(error("missing-url"), ParseError::MissingKey("URL"));
    // A localised name alone does not satisfy the required `Name`.
    assert_eq!(
        parse("[Desktop Entry]\nType=Application\nName[de]=x\nExec=true\n").unwrap_err(),
        ParseError::MissingKey("Name")
    );
}

/// An application entry without `Exec` is kept (desktop-file-validate
/// accepts it; such entries give windows their icons), with `exec` `None`;
/// its `exec_line` is `ExecError::Missing`.
#[test]
fn applications_without_exec_are_kept() {
    let icon_only = load("valid/icon-only.desktop", None);
    assert_eq!(icon_only.kind, EntryKind::Application);
    assert_eq!(icon_only.name, "Icon Only");
    assert_eq!(icon_only.icon.as_deref(), Some("org.example.IconOnly"));
    assert!(icon_only.no_display);
    assert_eq!(
        icon_only.startup_wm_class.as_deref(),
        Some("icon-only-window")
    );
    assert_eq!(icon_only.exec, None);
    assert_eq!(icon_only.exec_line(None).unwrap_err(), ExecError::Missing);
    // Neither NoDisplay nor DBusActivatable: still kept.
    let bare = parse("[Desktop Entry]\nType=Application\nName=No Exec\n").unwrap();
    assert_eq!(bare.exec, None);
    assert!(!bare.dbus_activatable);
}

#[test]
fn load_reports_errors_as_io_errors() {
    let error =
        DesktopEntry::load(&fixture("invalid/bad-line.desktop"), "x.desktop", None).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("line 5"), "{error}");
    let missing = DesktopEntry::load(&fixture("nope.desktop"), "x.desktop", None).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    let dir = common::scratch("desktop-entry-encoding");
    let path = dir.join("latin1.desktop");
    std::fs::write(
        &path,
        b"[Desktop Entry]\nType=Application\nName=caf\xe9\nExec=true\n",
    )
    .unwrap();
    let error = DesktopEntry::load(&path, "latin1.desktop", None).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("UTF-8"), "{error}");
}

#[test]
fn actions_need_a_group_with_a_name() {
    let entry = parse(
        "[Desktop Entry]\nType=Application\nName=A\nExec=true\nActions=one;two;three;\n\
         [Desktop Action one]\nName=First\nIcon=i1\nExec=a --one\n\
         [Desktop Action three]\nExec=a --three\n\
         [Desktop Action two]\nName=Second\n",
    )
    .unwrap();
    // `three` has no Name, `missing` no group: skipped, in `Actions` order.
    let ids: Vec<&str> = entry
        .actions
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    assert_eq!(ids, ["one", "two"]);
    assert_eq!(entry.actions[0].icon.as_deref(), Some("i1"));
    assert_eq!(entry.actions[1].exec, None);
    assert_eq!(
        entry.exec_line(Some("two")).unwrap_err(),
        ExecError::Missing
    );
    assert_eq!(
        entry.exec_line(Some("three")).unwrap_err(),
        ExecError::Missing
    );
    assert!(entry.exec_line(Some("one")).is_ok());
    assert!(entry.exec_line(None).is_ok());
}

// Visibility

fn entry_with(extra: &str) -> DesktopEntry {
    parse(&common::desktop("E", "true", extra)).unwrap()
}

#[test]
fn should_show_matrix() {
    let desktops = names(&["Hyprland", "GNOME"]);
    let shown = |extra: &str| entry_with(extra).should_show(&desktops);
    assert!(shown(""));
    assert!(!shown("NoDisplay=true"));
    assert!(!shown("Hidden=true"));
    assert!(shown("NoDisplay=false\nHidden=false"));
    assert!(shown("OnlyShowIn=GNOME;KDE;"));
    assert!(shown("OnlyShowIn=Hyprland;"));
    assert!(!shown("OnlyShowIn=KDE;XFCE;"));
    assert!(!shown("NotShowIn=GNOME;"));
    assert!(shown("NotShowIn=KDE;"));
    // Names are compared case-sensitively.
    assert!(!shown("OnlyShowIn=gnome;"));
    assert!(shown("NotShowIn=gnome;"));
    assert!(entry_with("").should_show(&[]));
    assert!(!entry_with("OnlyShowIn=GNOME;").should_show(&[]));
    // Only applications and links are shown.
    let directory = parse("[Desktop Entry]\nType=Directory\nName=D\n").unwrap();
    assert!(!directory.should_show(&desktops));
    let link = parse("[Desktop Entry]\nType=Link\nName=L\nURL=x\n").unwrap();
    assert!(link.should_show(&desktops));
}

#[test]
fn try_exec_checks_for_an_executable() {
    let dir = common::scratch("desktop-entry-tryexec");
    let executable = dir.join("tool");
    let plain = dir.join("plain");
    common::write(&executable, "#!/bin/sh\n");
    common::write(&plain, "text\n");
    std::fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::set_permissions(&plain, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    let path_env = dir.as_os_str();
    let ok = |try_exec: &str, path: Option<&OsStr>| {
        entry_with(&format!("TryExec={try_exec}")).try_exec_ok(path)
    };
    assert!(entry_with("").try_exec_ok(None));
    assert!(ok("tool", Some(path_env)));
    assert!(!ok("tool", None));
    assert!(!ok("plain", Some(path_env)));
    assert!(!ok("absent", Some(path_env)));
    assert!(ok(executable.to_str().unwrap(), None));
    assert!(!ok(plain.to_str().unwrap(), None));
    assert!(!ok(dir.join("absent").to_str().unwrap(), None));
    // A directory is no program.
    assert!(!ok(dir.to_str().unwrap(), None));
    // The search path is the one given, split at `:`.
    let joined = std::env::join_paths([Path::new("/nonexistent-dir"), dir.as_path()]).unwrap();
    assert!(ok("tool", Some(&joined)));
}

#[test]
fn desktop_file_ids() {
    let dir = Path::new("/usr/share/applications");
    let id = |path: &str| desktop_file_id(dir, Path::new(path));
    assert_eq!(
        id("/usr/share/applications/org.gnome.Nautilus.desktop").as_deref(),
        Some("org.gnome.Nautilus.desktop")
    );
    assert_eq!(
        id("/usr/share/applications/kde/konsole.desktop").as_deref(),
        Some("kde-konsole.desktop")
    );
    assert_eq!(
        id("/usr/share/applications/a/b/c.desktop").as_deref(),
        Some("a-b-c.desktop")
    );
    assert_eq!(id("/usr/share/applications/readme.txt"), None);
    assert_eq!(id("/usr/share/applications/dir/"), None);
    assert_eq!(id("/elsewhere/x.desktop"), None);
    assert_eq!(id("/usr/share/applications"), None);
}

// Exec

fn parse_exec(exec: &str) -> ExecLine {
    ExecLine::parse(exec).unwrap()
}

fn lit(text: &str) -> ExecArg {
    ExecArg::Literal(text.to_owned())
}

#[test]
fn exec_splits_and_unquotes() {
    assert_eq!(parse_exec("a b  c").args, [lit("a"), lit("b"), lit("c")]);
    assert_eq!(parse_exec("  a ").args, [lit("a")]);
    assert_eq!(
        parse_exec("\"/usr/bin/my app\" --x \"two words\"").args,
        [lit("/usr/bin/my app"), lit("--x"), lit("two words")]
    );
    // Escapes inside quotes: `\"` `` \` `` `\$` `\\`; other backslashes stay.
    assert_eq!(
        parse_exec(r#"p "a \" \` \$ \\ \n""#).args,
        [lit("p"), lit("a \" ` $ \\ \\n")]
    );
    // Reserved characters outside quotes are literal; no shell involved.
    assert_eq!(
        parse_exec(r"p a\b $HOME `x` 'y' *").args,
        [
            lit("p"),
            lit(r"a\b"),
            lit("$HOME"),
            lit("`x`"),
            lit("'y'"),
            lit("*")
        ]
    );
    // An empty quoted argument is an argument.
    assert_eq!(parse_exec("p \"\" x").args, [lit("p"), lit(""), lit("x")]);
    // A quoted part inside an argument joins it.
    assert_eq!(
        parse_exec("env WINEPREFIX=\"/opt/foo/.wine\" wine").args,
        [lit("env"), lit("WINEPREFIX=/opt/foo/.wine"), lit("wine")]
    );
}

// The specification's rule: the string escape is applied before the quoting
// rule, so a literal backslash in a quoted argument takes four backslashes
// in the file and a dollar sign `\\$`.
#[test]
fn exec_through_the_files_string_escapes() {
    let entry =
        parse("[Desktop Entry]\nType=Application\nName=E\nExec=p \"\\\\\\\\\" \"\\\\$x\"\n")
            .unwrap();
    assert_eq!(entry.exec.as_deref(), Some("p \"\\\\\" \"\\$x\""));
    assert_eq!(
        entry.exec_line(None).unwrap().args,
        [lit("p"), lit("\\"), lit("$x")]
    );
}

#[test]
fn exec_errors() {
    for (exec, error) in [
        ("", ExecError::Empty),
        ("   ", ExecError::Empty),
        ("%d", ExecError::Empty),
        ("p \"unclosed", ExecError::UnterminatedQuote),
        ("p \"a\\\"", ExecError::UnterminatedQuote),
        ("p %x", ExecError::UnknownFieldCode('x')),
        ("p %", ExecError::UnknownFieldCode('%')),
        ("p \"%q\"", ExecError::UnknownFieldCode('q')),
        ("p \"%f\"", ExecError::MisplacedFieldCode('f')),
        ("p \"a%U\"", ExecError::MisplacedFieldCode('U')),
        ("p x%F", ExecError::MisplacedFieldCode('F')),
        ("p %Fx", ExecError::MisplacedFieldCode('F')),
        ("p a%U", ExecError::MisplacedFieldCode('U')),
        ("p --icon=%i", ExecError::MisplacedFieldCode('i')),
    ] {
        assert_eq!(ExecLine::parse(exec).unwrap_err(), error, "{exec:?}");
    }
}

#[test]
fn exec_field_codes_parse() {
    let line = parse_exec("p %f %F %u %U %i %c %k --a=%f --b=%u:%c %%");
    assert_eq!(
        line.args,
        [
            lit("p"),
            ExecArg::Field(FieldCode::File),
            ExecArg::Field(FieldCode::Files),
            ExecArg::Field(FieldCode::Url),
            ExecArg::Field(FieldCode::Urls),
            ExecArg::Field(FieldCode::Icon),
            ExecArg::Field(FieldCode::Name),
            ExecArg::Field(FieldCode::Location),
            ExecArg::Template(vec![
                ExecPiece::Text("--a=".to_owned()),
                ExecPiece::Field(FieldCode::File)
            ]),
            ExecArg::Template(vec![
                ExecPiece::Text("--b=".to_owned()),
                ExecPiece::Field(FieldCode::Url),
                ExecPiece::Text(":".to_owned()),
                ExecPiece::Field(FieldCode::Name),
            ]),
            lit("%"),
        ]
    );
    // Deprecated codes vanish, alone or inside an argument.
    assert_eq!(
        parse_exec("p %d %D %n %N %v %m x%dy").args,
        [lit("p"), lit("xy")]
    );
    assert!(line.accepts_targets());
    assert!(!parse_exec("p %i %c %k %%").accepts_targets());
    assert!(parse_exec("p --a=%u").accepts_targets());
}

fn context() -> ExecContext {
    ExecContext {
        files: vec![
            PathBuf::from("/a/one.txt"),
            PathBuf::from("/b/two words.txt"),
        ],
        urls: Vec::new(),
        icon: Some("my-icon".to_owned()),
        name: Some("My App".to_owned()),
        location: Some(PathBuf::from("/usr/share/applications/my.desktop")),
    }
}

fn argv(lines: &[&[&str]]) -> Vec<Vec<String>> {
    lines.iter().map(|line| names(line)).collect()
}

#[test]
fn expand_single_file_codes_make_one_line_per_target() {
    let line = parse_exec("p --file=%f");
    assert_eq!(
        line.expand(&context()),
        argv(&[
            &["p", "--file=/a/one.txt"],
            &["p", "--file=/b/two words.txt"]
        ])
    );
    assert_eq!(
        parse_exec("p %f").expand(&context()),
        argv(&[&["p", "/a/one.txt"], &["p", "/b/two words.txt"]])
    );
    // Without targets: the argument that is exactly the code goes, an
    // embedded code becomes the empty string.
    let none = ExecContext::default();
    assert_eq!(parse_exec("p %f x").expand(&none), argv(&[&["p", "x"]]));
    assert_eq!(
        parse_exec("p --file=%f").expand(&none),
        argv(&[&["p", "--file="]])
    );
    assert_eq!(parse_exec("p %u").expand(&none), argv(&[&["p"]]));
}

#[test]
fn expand_plural_codes_stay_in_one_line() {
    assert_eq!(
        parse_exec("p %F end").expand(&context()),
        argv(&[&["p", "/a/one.txt", "/b/two words.txt", "end"]])
    );
    assert_eq!(
        parse_exec("p %U").expand(&context()),
        argv(&[&["p", "file:///a/one.txt", "file:///b/two%20words.txt"]])
    );
    assert_eq!(
        parse_exec("p %F").expand(&ExecContext::default()),
        argv(&[&["p"]])
    );
}

#[test]
fn expand_converts_between_files_and_urls() {
    let mixed = ExecContext {
        files: vec![PathBuf::from("/a/b c/é&#?.txt")],
        urls: vec![
            "https://example.org/x".to_owned(),
            "file:///srv/a%20b/c.txt".to_owned(),
            "file://localhost/srv/d.txt".to_owned(),
            "file://elsewhere/srv/e.txt".to_owned(),
        ],
        ..ExecContext::default()
    };
    // `%u`: every target as a URL (files percent-encoded, RFC 3986's
    // unreserved characters and `/` kept).
    assert_eq!(
        parse_exec("p %u").expand(&mixed),
        argv(&[
            &["p", "file:///a/b%20c/%C3%A9%26%23%3F.txt"],
            &["p", "https://example.org/x"],
            &["p", "file:///srv/a%20b/c.txt"],
            &["p", "file://localhost/srv/d.txt"],
            &["p", "file://elsewhere/srv/e.txt"],
        ])
    );
    // `%f`: `file://` URLs become paths; other URLs are dropped.
    assert_eq!(
        parse_exec("p %f").expand(&mixed),
        argv(&[
            &["p", "/a/b c/é&#?.txt"],
            &["p", "/srv/a b/c.txt"],
            &["p", "/srv/d.txt"],
        ])
    );
    assert_eq!(
        parse_exec("p %F").expand(&mixed),
        argv(&[&["p", "/a/b c/é&#?.txt", "/srv/a b/c.txt", "/srv/d.txt"]])
    );
    assert_eq!(
        parse_exec("p %U").expand(&mixed),
        argv(&[&[
            "p",
            "file:///a/b%20c/%C3%A9%26%23%3F.txt",
            "https://example.org/x",
            "file:///srv/a%20b/c.txt",
            "file://localhost/srv/d.txt",
            "file://elsewhere/srv/e.txt",
        ]])
    );
}

#[test]
fn expand_other_codes() {
    let line = parse_exec("p %i %c %k --n=%c --k=%k %% 100%%");
    assert_eq!(
        line.expand(&context()),
        argv(&[&[
            "p",
            "--icon",
            "my-icon",
            "My App",
            "/usr/share/applications/my.desktop",
            "--n=My App",
            "--k=/usr/share/applications/my.desktop",
            "%",
            "100%",
        ]])
    );
    // `%i` without an icon expands to nothing; `%c` and `%k` likewise.
    let bare = ExecContext::default();
    assert_eq!(
        line.expand(&bare),
        argv(&[&["p", "--n=", "--k=", "%", "100%"]])
    );
    let empty_icon = ExecContext {
        icon: Some(String::new()),
        ..ExecContext::default()
    };
    assert_eq!(parse_exec("p %i").expand(&empty_icon), argv(&[&["p"]]));
}

// The validator of the freedesktop.org tools agrees with the parser.

#[test]
fn desktop_file_validate_agrees() {
    let Some(validator) = find_program("desktop-file-validate") else {
        eprintln!("skipped: desktop-file-validate is not installed");
        return;
    };
    let accepts = |path: &Path| {
        std::process::Command::new(&validator)
            .arg(path)
            .env_clear()
            .env("PATH", common::TEST_PATH)
            .output()
            .unwrap()
            .status
            .success()
    };
    let list = |dir: &str| -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(fixture(dir))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        files
    };
    for path in list("valid") {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(accepts(&path), "the validator rejects {}", path.display());
        assert!(
            parse(&text).is_ok(),
            "the parser rejects {}",
            path.display()
        );
    }
    // desktop-file-validate 0.28 does not check the key required of a
    // link; the parser follows the specification there. (It does not
    // require `Exec` of an application either, and neither does the parser:
    // `valid/icon-only.desktop`.)
    let validator_is_lenient = ["missing-url.desktop"];
    for path in list("invalid") {
        let name = path.file_name().unwrap().to_str().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            parse(&text).is_err(),
            "the parser accepts {}",
            path.display()
        );
        if !validator_is_lenient.contains(&name) {
            assert!(!accepts(&path), "the validator accepts {}", path.display());
        }
    }
}
