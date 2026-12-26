//! HyperTK, no upstream counterpart: the system's libpam
//! (`docs/api/hypertk-svc-pam.md`, section 5, test 19). Only the symbols
//! are resolved: no conversation is started, never for a real account or a
//! real PAM service.

use hypertk_svc_pam::Library;

#[test]
fn the_system_libpam_resolves() {
    let library = match Library::open_system() {
        Ok(library) => library,
        Err(error) => {
            println!("skipped: the system's libpam does not open: {error}");
            return;
        }
    };
    assert_eq!(library.path().as_os_str(), Library::SONAME);
    println!(
        "the system's libpam has pam_start_confdir: {}",
        library.supports_config_directory()
    );
}
