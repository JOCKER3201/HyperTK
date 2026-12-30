//! HyperTK, no upstream counterpart: the mlua feature check as a test, so
//! that `cargo test --workspace` fails when mlua gets `send` or `async`.

use std::path::Path;

use hypertk_xtask::lua_features::{forbidden, mlua_features};
use hypertk_xtask::workspace_root;

#[test]
fn mlua_has_neither_send_nor_async_in_this_workspace() {
    let root = workspace_root(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let features = mlua_features(&root).unwrap().expect("mlua is in the graph");
    assert!(features.contains("lua55"), "{features:?}");
    assert!(features.contains("vendored"), "{features:?}");
    assert!(forbidden(&features).is_empty(), "{features:?}");
}
