//! HyperTK, no upstream counterpart: reading sysfs attribute files (private).
//! Attributes are short text files with a trailing newline.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::Path;

/// The file's text without surrounding white space.
pub(crate) fn read_trimmed(path: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(path)?.trim().to_owned())
}

/// A decimal integer attribute.
pub(crate) fn read_u32(path: &Path) -> io::Result<u32> {
    let text = read_trimmed(path)?;
    text.parse().map_err(|_| invalid(path, &text))
}

/// A number attribute (IIO prints integers and decimals).
pub(crate) fn read_f64(path: &Path) -> io::Result<f64> {
    let text = read_trimmed(path)?;
    match text.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(value),
        _ => Err(invalid(path, &text)),
    }
}

/// A number attribute that may be missing: `Ok(None)` when the file does not
/// exist.
pub(crate) fn read_f64_opt(path: &Path) -> io::Result<Option<f64>> {
    match read_f64(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn invalid(path: &Path, text: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: not a number: {text:?}", path.display()),
    )
}

/// The names of the entries of `dir` (UTF-8 names only), in [`natural_cmp`]
/// order. A missing directory is an empty list.
pub(crate) fn entry_names(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort_by(|a, b| natural_cmp(a, b));
    Ok(names)
}

/// Orders names by their text before a trailing number, then by that
/// number (`iio:device2` before `iio:device10`), then by the whole text.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    fn split(name: &str) -> (&str, Option<u64>) {
        let digits = name.bytes().rev().take_while(u8::is_ascii_digit).count();
        let (head, tail) = name.split_at(name.len() - digits);
        (head, tail.parse().ok())
    }
    let (head_a, number_a) = split(a);
    let (head_b, number_b) = split(b);
    head_a
        .cmp(head_b)
        .then(number_a.cmp(&number_b))
        .then(a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_by_their_trailing_number() {
        let mut names = vec!["event10", "event2", "event1", "mouse0", "event"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["event", "event1", "event2", "event10", "mouse0"]);
        let mut names = vec!["iio:device10", "iio:device9", "iio:device0"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["iio:device0", "iio:device9", "iio:device10"]);
    }
}
