// HyperTK, no upstream counterpart: compiles the player's shaders
// (conversion, peak detection) with hypertk-shaders. `shaders/common.glsl`
// is inserted after the `#version` line of each shader (naga has no
// #include). Owner: video-player.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use hypertk_shaders::Stage;
use hypertk_shaders::compiler::Builder;

/// The shaders: file, stage, static name.
const SHADERS: &[(&str, Stage, &str)] = &[
    ("convert.vert", Stage::Vertex, "CONVERT_VERT"),
    ("convert.frag", Stage::Fragment, "CONVERT_FRAG"),
    ("peak_measure.comp", Stage::Compute, "PEAK_MEASURE_COMP"),
    ("peak_partial.comp", Stage::Compute, "PEAK_PARTIAL_COMP"),
    ("peak_reduce.comp", Stage::Compute, "PEAK_REDUCE_COMP"),
];

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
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
    for &(file, stage, name) in SHADERS {
        let source_path = source_dir.join(file);
        println!("cargo::rerun-if-changed={}", source_path.display());
        let source = fs::read_to_string(&source_path)
            .unwrap_or_else(|e| panic!("reading shaders/{file}: {e}"));
        // The vertex stage needs none of the common declarations.
        let combined = if stage == Stage::Vertex {
            source
        } else {
            insert_common(&source, &common, file)
        };
        let combined_path = glsl_dir.join(file);
        write_if_changed(&combined_path, &combined);
        builder = builder.shader_with(&combined_path, stage, name);
    }
    if let Err(e) = builder.write(&out_dir, "shaders.rs") {
        panic!("compiling the player's shaders: {e}");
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
