// HyperTK, no upstream counterpart: compiles the renderer's GLSL shaders to
// SPIR-V with hypertk-shaders. `shaders/common.glsl` is inserted after the
// `#version` line of each primitive shader (naga has no #include); the
// shader-node vertex stage (`quad.vert`) is compiled as it is.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use hypertk_shaders::Stage;
use hypertk_shaders::compiler::Builder;

/// Shaders that use the common declarations: file, stage, static name.
const PRIMITIVE_SHADERS: &[(&str, Stage, &str)] = &[
    ("prim.vert", Stage::Vertex, "PRIM_VERT"),
    ("rect.frag", Stage::Fragment, "RECT_FRAG"),
    ("image.frag", Stage::Fragment, "IMAGE_FRAG"),
    ("blur_down.frag", Stage::Fragment, "BLUR_DOWN_FRAG"),
    ("blur_up.frag", Stage::Fragment, "BLUR_UP_FRAG"),
];

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let source_dir = manifest_dir.join("shaders");
    let glsl_dir = out_dir.join("glsl");
    fs::create_dir_all(&glsl_dir).expect("creating the GLSL output directory");

    let common_path = source_dir.join("common.glsl");
    println!("cargo::rerun-if-changed={}", common_path.display());
    let common = fs::read_to_string(&common_path).expect("reading shaders/common.glsl");

    let mut builder = Builder::new();
    for &(file, stage, name) in PRIMITIVE_SHADERS {
        let source_path = source_dir.join(file);
        println!("cargo::rerun-if-changed={}", source_path.display());
        let source = fs::read_to_string(&source_path)
            .unwrap_or_else(|e| panic!("reading shaders/{file}: {e}"));
        let combined = insert_common(&source, &common, file);
        let combined_path = glsl_dir.join(file);
        write_if_changed(&combined_path, &combined);
        builder = builder.shader_with(&combined_path, stage, name);
    }
    let quad = source_dir.join("quad.vert");
    println!("cargo::rerun-if-changed={}", quad.display());
    builder = builder.shader_with(&quad, Stage::Vertex, "QUAD_VERT");

    if let Err(e) = builder.write(&out_dir, "shaders.rs") {
        panic!("compiling the renderer's shaders: {e}");
    }

    // hyper-shell's ShaderEffect shaders from hypertk-shaders' fixtures, for
    // the shader-node render tests (tests/render.rs includes the file).
    let fixtures = manifest_dir.join("../shaders/tests/fixtures");
    let tests = Builder::new()
        .shader_with(
            fixtures.join("wallpaper.frag"),
            Stage::Fragment,
            "WALLPAPER_FRAG",
        )
        .shader_with(
            fixtures.join("silhouette.frag"),
            Stage::Fragment,
            "SILHOUETTE_FRAG",
        );
    if let Err(e) = tests.write(&out_dir, "test_shaders.rs") {
        panic!("compiling the test shaders: {e}");
    }
}

/// `source` with `common` inserted after its first line (`#version`).
fn insert_common(source: &str, common: &str, file: &str) -> String {
    let (version, rest) = source
        .split_once('\n')
        .unwrap_or_else(|| panic!("shaders/{file} has no #version line"));
    assert!(
        version.starts_with("#version"),
        "shaders/{file} must start with #version"
    );
    format!("{version}\n{common}\n{rest}")
}

fn write_if_changed(path: &Path, content: &str) {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return;
    }
    fs::write(path, content).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
}
