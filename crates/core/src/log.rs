//! HyperTK, no upstream counterpart: the stderr logger behind the `log`
//! crate's macros.
//!
//! Filter syntax (`HYPERTK_LOG`, or the `spec` argument): a comma-separated
//! list of `level` and `target=level` items, `target` a module path prefix
//! (`hypertk_present=debug,info`). Levels: `off`, `error`, `warn`, `info`,
//! `debug`, `trace`. Default: `info`. Lines look like
//! `[    1.234567] WARN  hypertk_present::surface: message` (seconds since
//! `init`).

use std::env;
use std::io::Write;
use std::sync::Once;
use std::time::{Duration, Instant};

use ::log::{LevelFilter, Log, Metadata, Record, SetLoggerError};

/// The environment variable that holds the filter.
const ENV_VAR: &str = "HYPERTK_LOG";

/// The logger's filter: a default level and per-target overrides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    /// The level of targets without an override.
    pub default: ::log::LevelFilter,
    /// `(target prefix, level)`, longest prefix wins.
    pub targets: Vec<(String, ::log::LevelFilter)>,
}

impl Filter {
    /// Parses a filter; unknown items are ignored with a warning on stderr.
    /// Without a bare level the default is `info`.
    pub fn parse(spec: &str) -> Filter {
        let mut filter = Filter {
            default: LevelFilter::Info,
            targets: Vec::new(),
        };
        for item in spec
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            match item.split_once('=') {
                Some((target, level)) => match (target.trim(), level.trim().parse()) {
                    (target, Ok(level)) if !target.is_empty() => {
                        filter.targets.push((target.to_owned(), level));
                    }
                    _ => warn_ignored(item),
                },
                None => match item.parse() {
                    Ok(level) => filter.default = level,
                    Err(_) => warn_ignored(item),
                },
            }
        }
        filter
    }

    /// The level for `target`.
    pub fn level_for(&self, target: &str) -> ::log::LevelFilter {
        self.targets
            .iter()
            .filter(|(prefix, _)| matches_prefix(target, prefix))
            .max_by_key(|(prefix, _)| prefix.len())
            .map_or(self.default, |(_, level)| *level)
    }

    /// The most verbose level any target can have.
    fn max_level(&self) -> LevelFilter {
        self.targets
            .iter()
            .map(|(_, level)| *level)
            .fold(self.default, |most, level| most.max(level))
    }
}

/// Whether `prefix` names `target` or one of its parent modules.
fn matches_prefix(target: &str, prefix: &str) -> bool {
    target
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

fn warn_ignored(item: &str) {
    // The logger is not installed yet: write directly.
    let _ = writeln!(
        std::io::stderr(),
        "hypertk: ignoring the log filter item `{item}` (use `level` or `target=level`)"
    );
}

struct StderrLogger {
    filter: Filter,
    start: Instant,
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.filter.level_for(metadata.target())
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_line(self.start.elapsed(), record);
        // One write per line, so that lines of several threads do not mix.
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }

    fn flush(&self) {}
}

/// `[    1.234567] WARN  target: message`, newline included.
fn format_line(elapsed: Duration, record: &Record<'_>) -> String {
    format!(
        "[{:5}.{:06}] {:<5} {}: {}\n",
        elapsed.as_secs(),
        elapsed.subsec_micros(),
        record.level(),
        record.target(),
        record.args()
    )
}

fn install(spec: &str) -> Result<(), SetLoggerError> {
    let filter = Filter::parse(spec);
    let max = filter.max_level();
    // The logger lives as long as the process.
    let logger: &'static StderrLogger = Box::leak(Box::new(StderrLogger {
        filter,
        start: Instant::now(),
    }));
    ::log::set_logger(logger)?;
    ::log::set_max_level(max);
    Ok(())
}

/// Installs the logger with the filter from `HYPERTK_LOG` (default
/// `info`). Fails when a logger is already installed.
pub fn init() -> Result<(), ::log::SetLoggerError> {
    install(&env::var(ENV_VAR).unwrap_or_default())
}

/// Installs the logger with an explicit filter.
pub fn init_with(spec: &str) -> Result<(), ::log::SetLoggerError> {
    install(spec)
}

/// For tests: installs the logger once per process (later calls do
/// nothing), filter from `HYPERTK_LOG`, default `warn`.
pub fn init_for_tests() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let spec = env::var(ENV_VAR).unwrap_or_else(|_| "warn".to_owned());
        // Another logger may be installed already: tests then use that one.
        let _ = install(&spec);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_info() {
        let filter = Filter::parse("");
        assert_eq!(filter.default, LevelFilter::Info);
        assert!(filter.targets.is_empty());
    }

    #[test]
    fn bare_level_sets_the_default() {
        assert_eq!(Filter::parse("debug").default, LevelFilter::Debug);
        assert_eq!(Filter::parse("OFF").default, LevelFilter::Off);
        assert_eq!(Filter::parse(" warn ").default, LevelFilter::Warn);
    }

    #[test]
    fn targets_override_the_default() {
        let filter = Filter::parse("hypertk_present=debug,info,hypertk_present::surface=trace");
        assert_eq!(filter.default, LevelFilter::Info);
        assert_eq!(filter.level_for("hypertk_input"), LevelFilter::Info);
        assert_eq!(filter.level_for("hypertk_present"), LevelFilter::Debug);
        assert_eq!(
            filter.level_for("hypertk_present::buffers"),
            LevelFilter::Debug
        );
        assert_eq!(
            filter.level_for("hypertk_present::surface"),
            LevelFilter::Trace
        );
        assert_eq!(
            filter.level_for("hypertk_present::surface::frames"),
            LevelFilter::Trace
        );
    }

    #[test]
    fn prefix_stops_at_module_boundaries() {
        let filter = Filter::parse("warn,hypertk=trace");
        assert_eq!(filter.level_for("hypertk_present"), LevelFilter::Warn);
        assert_eq!(filter.level_for("hypertk::item"), LevelFilter::Trace);
    }

    #[test]
    fn unknown_items_are_ignored() {
        let filter = Filter::parse("loud,hypertk=verbose,=debug,error");
        assert_eq!(filter.default, LevelFilter::Error);
        assert!(filter.targets.is_empty());
    }

    fn line(
        level: ::log::Level,
        target: &str,
        elapsed: Duration,
        message: std::fmt::Arguments<'_>,
    ) -> String {
        let record = Record::builder()
            .level(level)
            .target(target)
            .args(message)
            .build();
        format_line(elapsed, &record)
    }

    #[test]
    fn lines_have_the_documented_shape() {
        assert_eq!(
            line(
                ::log::Level::Warn,
                "hypertk_present::surface",
                Duration::new(1, 234_567_000),
                format_args!("lost {} frames", 3)
            ),
            "[    1.234567] WARN  hypertk_present::surface: lost 3 frames\n"
        );
        assert_eq!(
            line(
                ::log::Level::Error,
                "t",
                Duration::new(12345, 5_000),
                format_args!("x")
            ),
            "[12345.000005] ERROR t: x\n"
        );
    }

    #[test]
    fn the_logger_honours_its_filter() {
        let logger = StderrLogger {
            filter: Filter::parse("warn,noisy=trace"),
            start: Instant::now(),
        };
        let enabled = |target: &str, level| {
            logger.enabled(&Metadata::builder().level(level).target(target).build())
        };
        assert!(enabled("anything", ::log::Level::Warn));
        assert!(!enabled("anything", ::log::Level::Info));
        assert!(enabled("noisy::part", ::log::Level::Trace));
    }

    #[test]
    fn max_level_covers_the_targets() {
        assert_eq!(
            Filter::parse("warn,a=trace").max_level(),
            LevelFilter::Trace
        );
        assert_eq!(Filter::parse("debug,a=off").max_level(), LevelFilter::Debug);
    }
}
