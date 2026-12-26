//! HyperTK, no upstream counterpart: the one-way migration of the old
//! settings files into dconf (run once).

use std::io;
use std::path::{Path, PathBuf};

use hypertk_gvariant::Variant;

use crate::changeset::Changeset;
use crate::client::Client;

/// Where the old settings are.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigrationSources {
    /// hyper-shell's `settings.json` (the QML shell keeps it in
    /// `$HYPER_SHELL_CONFIG_DIR`, which HyperDE sets to
    /// `$XDG_CONFIG_HOME/hyperde/hyper-shell`, else in
    /// `$XDG_CONFIG_HOME/hyper-shell`).
    pub settings_json: Option<PathBuf>,
    /// HyperDE's per-component directory (`$XDG_CONFIG_HOME/hyperde`).
    pub hyperde_dir: Option<PathBuf>,
}

impl MigrationSources {
    /// The sources for an environment: `hyper_shell_config_dir` (the value
    /// of `$HYPER_SHELL_CONFIG_DIR`) when given, else the HyperDE and plain
    /// locations under `config_home`; only files and directories that exist.
    pub fn locate(config_home: &Path, hyper_shell_config_dir: Option<&Path>) -> MigrationSources {
        let candidates: Vec<PathBuf> = match hyper_shell_config_dir {
            Some(dir) => vec![dir.join("settings.json")],
            None => vec![
                config_home
                    .join("hyperde")
                    .join("hyper-shell")
                    .join("settings.json"),
                config_home.join("hyper-shell").join("settings.json"),
            ],
        };
        let hyperde_dir = config_home.join("hyperde");
        MigrationSources {
            settings_json: candidates.into_iter().find(|p| p.is_file()),
            hyperde_dir: hyperde_dir.is_dir().then_some(hyperde_dir),
        }
    }
}

/// One old setting offered to the mapping.
#[derive(Clone, Debug, PartialEq)]
pub enum OldSetting<'a> {
    /// A member of `settings.json`: its JSON path (`bar.height`,
    /// `quickSettings.tiles`) and value.
    Json {
        /// Dotted path.
        path: &'a str,
        /// Value.
        value: &'a serde_json::Value,
    },
    /// A file of a HyperDE component directory: the path relative to
    /// `hyperde_dir` and its content.
    File {
        /// Relative path (`hyprland/hyperde/workspaces.lua`).
        path: &'a Path,
        /// The file's bytes.
        content: &'a [u8],
    },
}

/// What a migration did.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigrationReport {
    /// The marker key was set already: nothing was done.
    pub already_done: bool,
    /// Keys written.
    pub written: Vec<String>,
    /// Old settings the mapping did not take (for the log).
    pub skipped: Vec<String>,
}

/// Runs the migration once: when `marker_key` is not set, every old setting
/// goes through `map` (old setting → dconf key and value), and the results
/// plus `marker_key = true` are written in one change set, then
/// [`Client::sync`] waits for the service. The old files are left as they
/// are. The mapping table itself belongs to the program (hyper-shell).
pub fn migrate(
    client: &Client,
    sources: &MigrationSources,
    marker_key: &str,
    map: &dyn Fn(&OldSetting<'_>) -> Vec<(String, Variant)>,
) -> io::Result<MigrationReport> {
    if client.read(marker_key).is_some() {
        return Ok(MigrationReport {
            already_done: true,
            ..MigrationReport::default()
        });
    }
    let mut report = MigrationReport::default();
    let mut changeset = Changeset::new();
    let mut offer = |label: String, setting: &OldSetting<'_>, report: &mut MigrationReport| {
        let mapped = map(setting);
        if mapped.is_empty() {
            report.skipped.push(label);
        }
        for (key, value) in mapped {
            changeset.set(&key, value);
            report.written.push(key);
        }
    };
    if let Some(path) = &sources.settings_json {
        let text = std::fs::read(path)?;
        let json: serde_json::Value = serde_json::from_slice(&text).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        })?;
        let mut leaves = Vec::new();
        flatten(&json, String::new(), &mut leaves);
        for (path, value) in &leaves {
            offer(path.clone(), &OldSetting::Json { path, value }, &mut report);
        }
    }
    if let Some(dir) = &sources.hyperde_dir {
        let mut files = Vec::new();
        collect_files(dir, Path::new(""), &mut files)?;
        for relative in files {
            if sources.settings_json.as_deref() == Some(dir.join(&relative).as_path()) {
                continue;
            }
            let content = std::fs::read(dir.join(&relative))?;
            offer(
                relative.display().to_string(),
                &OldSetting::File {
                    path: &relative,
                    content: &content,
                },
                &mut report,
            );
        }
    }
    changeset.set(marker_key, Variant::Boolean(true));
    report.written.sort();
    report.written.dedup();
    client.change(changeset)?;
    client.sync()?;
    if let Some(error) = client.take_error() {
        return Err(io::Error::other(error));
    }
    Ok(report)
}

/// The leaves of a JSON document with their dotted paths (objects are
/// descended into; arrays, strings, numbers, booleans and null are leaves).
fn flatten(value: &serde_json::Value, path: String, out: &mut Vec<(String, serde_json::Value)>) {
    match value {
        serde_json::Value::Object(members) if !members.is_empty() || path.is_empty() => {
            for (name, member) in members {
                let child = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                flatten(member, child, out);
            }
        }
        leaf => out.push((path, leaf.clone())),
    }
}

/// Every regular file under `root/relative`, as paths relative to `root`,
/// sorted; symbolic links are not followed.
fn collect_files(root: &Path, relative: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(root.join(relative))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let kind = entry.file_type()?;
        let path = relative.join(entry.file_name());
        if kind.is_dir() {
            collect_files(root, &path, out)?;
        } else if kind.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_gives_dotted_leaves() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"bar": {"height": 48, "dock": {"pinned": ["a", "b"]}}, "dark": true, "empty": {}}"#,
        )
        .unwrap();
        let mut leaves = Vec::new();
        flatten(&json, String::new(), &mut leaves);
        let paths: Vec<&str> = leaves.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["bar.dock.pinned", "bar.height", "dark", "empty"]);
    }
}
