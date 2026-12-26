//! HyperTK, no upstream counterpart: opening libpam (`docs/api/hypertk-svc-pam.md`,
//! section 5, test 14) against the fake's variants.

mod support;

use std::path::Path;

use hypertk_svc_pam::{Error, Library};
use support::{Variant, fake_path};

#[test]
fn every_symbol_resolves() {
    let path = fake_path(Variant::Full);
    let library = Library::open(&path).unwrap();
    assert_eq!(library.path(), path);
    assert!(library.supports_config_directory());
    let shown = format!("{library:?}");
    assert!(shown.contains("config_directory: true"), "{shown}");
    // Opening the same file again gives a second handle on the loaded object.
    let again = Library::open(&path).unwrap();
    assert!(again.supports_config_directory());
    let clone = library.clone();
    assert_eq!(clone.path(), library.path());
}

#[test]
fn pam_start_confdir_is_optional() {
    let library = Library::open(&fake_path(Variant::NoConfdir)).unwrap();
    assert!(!library.supports_config_directory());
}

#[test]
fn a_missing_required_symbol_is_named() {
    match Library::open(&fake_path(Variant::NoSetcred)) {
        Err(Error::Library(text)) => assert!(text.contains("pam_setcred"), "{text}"),
        other => panic!("expected Error::Library, got {other:?}"),
    }
}

#[test]
fn a_missing_file_reports_dlerror() {
    let missing = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-such-libpam/libpam.so.0");
    match Library::open(&missing) {
        // Both libcs' `dlerror` texts name the file that failed to load.
        Err(Error::Library(text)) => assert!(text.contains("no-such-libpam"), "{text}"),
        other => panic!("expected Error::Library, got {other:?}"),
    }
}

#[test]
fn library_is_send_and_sync() {
    fn check<T: Send + Sync + Clone>() {}
    check::<Library>();
}
