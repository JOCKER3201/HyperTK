// HyperTK, no upstream counterpart: the generated Rust file compiles and
// carries the compiler's output unchanged.
//
// `tests/fixtures/generated.rs` is what `Builder` writes for the three
// hyper-shell fixtures. This test includes it (so it must compile as a
// build script's output would) and checks that `Builder` still produces it
// byte for byte. When a naga update changes the SPIR-V, regenerate it with
// `HYPERTK_SHADERS_BLESS=1 cargo test -p hypertk-shaders --test generated`.

use std::path::Path;

use hypertk_shaders::compiler::{self, Builder, compile};
use hypertk_shaders::{ShaderModule, Stage, UniformType};

include!("fixtures/generated.rs");

fn fixtures() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
}

fn build() -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("generated");
    std::fs::create_dir_all(&dir).unwrap();
    let path = Builder::new()
        .shader(fixtures().join("frame.frag"))
        .shader(fixtures().join("wallpaper.frag"))
        .shader(fixtures().join("silhouette.frag"))
        .write(&dir, "shaders.rs")
        .unwrap_or_else(|e| panic!("{e}"));
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn builder_output_matches_the_included_file() {
    let generated = build();
    let golden = fixtures().join("generated.rs");
    if std::env::var_os("HYPERTK_SHADERS_BLESS").is_some() {
        std::fs::write(&golden, &generated).unwrap();
        return;
    }
    assert!(
        std::fs::read_to_string(golden).unwrap() == generated,
        "tests/fixtures/generated.rs is stale (see this file's header)"
    );
}

fn check_against_compile(module: &ShaderModule, file: &str) {
    let source = std::fs::read_to_string(fixtures().join(file)).unwrap();
    let compiled = compile(&source, Stage::Fragment, file, &[]).unwrap();
    assert_eq!(module.name, file);
    assert_eq!(module.stage, compiled.stage);
    assert_eq!(module.entry_point, compiled.entry_point);
    assert_eq!(module.spirv, compiled.spirv.as_slice());
    assert_eq!(module.uniform_blocks.len(), compiled.uniform_blocks.len());
    for (table, owned) in module.uniform_blocks.iter().zip(&compiled.uniform_blocks) {
        assert_eq!(table.name, owned.name);
        assert_eq!(
            (table.set, table.binding, table.size),
            (owned.set, owned.binding, owned.size)
        );
        let members: Vec<compiler::Member> = table
            .members
            .iter()
            .map(|m| compiler::Member {
                name: m.name.to_owned(),
                offset: m.offset,
                size: m.size,
                ty: m.ty,
                array_len: m.array_len,
                array_stride: m.array_stride,
            })
            .collect();
        assert_eq!(members, owned.members);
    }
    let textures: Vec<compiler::Texture> = module
        .textures
        .iter()
        .map(|t| compiler::Texture {
            name: t.name.to_owned(),
            set: t.set,
            texture_binding: t.texture_binding,
            sampler_binding: t.sampler_binding,
        })
        .collect();
    assert_eq!(textures, compiled.textures);
}

#[test]
fn included_tables_equal_the_compiler_output() {
    check_against_compile(&FRAME_FRAG, "frame.frag");
    check_against_compile(&WALLPAPER_FRAG, "wallpaper.frag");
    check_against_compile(&SILHOUETTE_FRAG, "silhouette.frag");
}

#[test]
fn included_tables_follow_the_shader_effect_contract() {
    for module in [&FRAME_FRAG, &WALLPAPER_FRAG, &SILHOUETTE_FRAG] {
        let block = module.block(0).expect("block at binding 0");
        let matrix = block.member("qt_Matrix").unwrap();
        assert_eq!((matrix.offset, matrix.ty), (0, UniformType::Mat4));
        let opacity = block.member("qt_Opacity").unwrap();
        assert_eq!((opacity.offset, opacity.ty), (64, UniformType::Float));
    }
    let source = SILHOUETTE_FRAG.texture("source").unwrap();
    assert_eq!((source.texture_binding, source.sampler_binding), (1, 1));
}
