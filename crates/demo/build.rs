// HyperTK, no upstream counterpart: compiles the demo's shader node,
// hyper-shell's default wallpaper (wallpaper.frag, kept unchanged among
// hypertk-shaders' test fixtures), to SPIR-V with hypertk-shaders.

use std::path::PathBuf;

use hypertk_shaders::Stage;
use hypertk_shaders::compiler::Builder;

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let wallpaper = manifest_dir.join("../shaders/tests/fixtures/wallpaper.frag");
    let builder = Builder::new().shader_with(wallpaper, Stage::Fragment, "WALLPAPER_FRAG");
    if let Err(e) = builder.write(&out_dir, "shaders.rs") {
        panic!("compiling the demo's shader: {e}");
    }
}
