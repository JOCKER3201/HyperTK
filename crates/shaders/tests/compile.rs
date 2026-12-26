// HyperTK, no upstream counterpart: tests of the compiler, the reflection and
// the uniform writer on hyper-shell's shaders.

use std::path::{Path, PathBuf};
use std::process::Command;

use hypertk_shaders::compiler::{
    self, Builder, CompiledShader, adapt_combined_samplers, compile, stage_for_path,
};
use hypertk_shaders::{Stage, UniformBlock, UniformMember, UniformType, UniformWriter};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name)).expect("fixture")
}

fn compile_fixture(name: &str) -> CompiledShader {
    compile(&fixture(name), Stage::Fragment, name, &[]).unwrap_or_else(|e| panic!("{e}"))
}

/// Checks the SPIR-V with SPIRV-Tools' validator for Vulkan 1.3 when it is
/// installed (it is not a build requirement).
fn spirv_val(name: &str, words: &[u32]) {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.spv"));
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(&path, bytes).unwrap();
    let status = Command::new("spirv-val")
        .env_clear()
        .arg("--target-env")
        .arg("vulkan1.3")
        .arg(&path)
        .status();
    match status {
        Ok(status) => assert!(status.success(), "spirv-val rejected {name}"),
        Err(_) => eprintln!("spirv-val not found: SPIR-V validation of {name} skipped"),
    }
}

fn member(block: &compiler::Block, name: &str) -> (u32, u32, UniformType) {
    let m = block
        .members
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no member {name}"));
    (m.offset, m.size, m.ty)
}

#[test]
fn adaptation_rewrites_a_sampler_line_exactly() {
    let source = "#version 450\n\
                  layout(binding = 1) uniform sampler2D source;\n\
                  void main() {}\n";
    let expected = "#version 450\n\
                    layout(binding = 1) uniform texture2D source_texture; \
                    layout(binding = 1) uniform sampler source_sampler;\n\
                    #define source sampler2D(source_texture, source_sampler)\n\
                    void main() {}\n";
    assert_eq!(adapt_combined_samplers(source), expected);
}

#[test]
fn adaptation_keeps_set_indent_and_comment() {
    let source = "  layout(set = 2, binding = 3) uniform highp sampler2D img; // the image\n";
    let expected = "  layout(set = 2, binding = 3) uniform texture2D img_texture; \
                    layout(set = 2, binding = 3) uniform sampler img_sampler; // the image\n\
                    #define img sampler2D(img_texture, img_sampler)\n";
    assert_eq!(adapt_combined_samplers(source), expected);
}

#[test]
fn adaptation_leaves_other_text_alone() {
    for source in [
        "",
        "#version 450\nvoid main() {}",
        "layout(location = 0) in vec2 uv;\n",
        "uniform sampler2D noBinding;\n",
        "layout(binding = 1) uniform texture2D t;\n",
        "layout(binding = 1) uniform sampler2D a, b;\n",
        "layout(binding = 1) uniform sampler2D a; int x;\n",
        "// layout(binding = 1) uniform sampler2D commented;\r\n",
        "layout(std140, binding = 0) uniform buf { float x; };\n",
    ] {
        assert_eq!(adapt_combined_samplers(source), source, "{source:?}");
    }
    // Hyper-shell's shaders without samplers come out byte-identical.
    for name in ["frame.frag", "wallpaper.frag"] {
        let source = fixture(name);
        assert_eq!(adapt_combined_samplers(&source), source, "{name}");
    }
}

#[test]
fn frame_frag_compiles_unchanged_with_std140_offsets() {
    let shader = compile_fixture("frame.frag");
    assert_eq!(shader.stage, Stage::Fragment);
    assert_eq!(shader.entry_point, "main");
    assert_eq!(shader.spirv[0], 0x0723_0203, "SPIR-V magic");
    assert_eq!(shader.spirv[1], 0x0001_0300, "SPIR-V 1.3");
    assert!(shader.textures.is_empty());
    assert_eq!(shader.uniform_blocks.len(), 1);
    let block = &shader.uniform_blocks[0];
    assert_eq!(
        (block.name.as_str(), block.set, block.binding),
        ("buf", 0, 0)
    );
    // std140 by hand: mat4 = 64 bytes at 0; floats at 64, 68, 72, 76; the
    // vec4s are 16-aligned from 80 on.
    assert_eq!(member(block, "qt_Matrix"), (0, 64, UniformType::Mat4));
    assert_eq!(member(block, "qt_Opacity"), (64, 4, UniformType::Float));
    assert_eq!(member(block, "widthPx"), (68, 4, UniformType::Float));
    assert_eq!(member(block, "heightPx"), (72, 4, UniformType::Float));
    assert_eq!(member(block, "cutoutRadius"), (76, 4, UniformType::Float));
    assert_eq!(member(block, "cutout"), (80, 16, UniformType::Vec4));
    assert_eq!(member(block, "drawerCutout"), (96, 16, UniformType::Vec4));
    assert_eq!(member(block, "surfaceColor"), (112, 16, UniformType::Vec4));
    assert_eq!(member(block, "shadowParam"), (160, 16, UniformType::Vec4));
    assert_eq!(member(block, "shadeColor"), (192, 16, UniformType::Vec4));
    assert_eq!(block.members.len(), 13);
    assert_eq!(block.size, 208);
    spirv_val("frame.frag", &shader.spirv);
}

#[test]
fn wallpaper_frag_compiles_unchanged_with_std140_offsets() {
    let shader = compile_fixture("wallpaper.frag");
    assert!(shader.textures.is_empty());
    assert_eq!(shader.uniform_blocks.len(), 1);
    let block = &shader.uniform_blocks[0];
    // An anonymous block: the block name is the type name.
    assert_eq!(
        (block.name.as_str(), block.set, block.binding),
        ("buf", 0, 0)
    );
    assert_eq!(member(block, "qt_Matrix"), (0, 64, UniformType::Mat4));
    assert_eq!(member(block, "qt_Opacity"), (64, 4, UniformType::Float));
    assert_eq!(member(block, "widthPx"), (68, 4, UniformType::Float));
    assert_eq!(member(block, "heightPx"), (72, 4, UniformType::Float));
    assert_eq!(member(block, "baseColor"), (80, 16, UniformType::Vec4));
    assert_eq!(member(block, "glowColor1"), (96, 16, UniformType::Vec4));
    assert_eq!(member(block, "glowColor3"), (128, 16, UniformType::Vec4));
    assert_eq!(block.size, 144);
    spirv_val("wallpaper.frag", &shader.spirv);
}

#[test]
fn silhouette_frag_compiles_through_the_adaptation() {
    let source = fixture("silhouette.frag");
    assert_ne!(adapt_combined_samplers(&source), source);
    let shader = compile_fixture("silhouette.frag");
    let block = &shader.uniform_blocks[0];
    assert_eq!(member(block, "qt_Matrix"), (0, 64, UniformType::Mat4));
    assert_eq!(member(block, "qt_Opacity"), (64, 4, UniformType::Float));
    assert_eq!(member(block, "tint"), (80, 16, UniformType::Vec4));
    assert_eq!(block.size, 96);
    assert_eq!(
        shader.textures,
        vec![compiler::Texture {
            name: "source".to_owned(),
            set: 0,
            texture_binding: 1,
            sampler_binding: 1,
        }]
    );
    spirv_val("silhouette.frag", &shader.spirv);
}

#[test]
fn arrays_matrices_and_vec3_follow_std140() {
    let source = "#version 450
layout(location = 0) out vec4 fragColor;
layout(std140, set = 1, binding = 2) uniform Params {
    vec3 a;
    float b;
    float arr[3];
    mat3 m;
    vec2 c;
    ivec4 i;
    uint u;
} p;
void main() {
    fragColor = vec4(p.a * p.b + p.m * vec3(p.arr[1]), p.c.x + float(p.i.x) + float(p.u));
}
";
    let shader = compile(source, Stage::Fragment, "params.frag", &[]).unwrap();
    let block = &shader.uniform_blocks[0];
    assert_eq!(
        (block.name.as_str(), block.set, block.binding),
        ("Params", 1, 2)
    );
    // vec3 at 0 (12 bytes), the float packs into its last 4 bytes.
    assert_eq!(member(block, "a"), (0, 12, UniformType::Vec3));
    assert_eq!(member(block, "b"), (12, 4, UniformType::Float));
    // Array elements are rounded up to 16 bytes in std140.
    let arr = block.members.iter().find(|m| m.name == "arr").unwrap();
    assert_eq!(
        (
            arr.offset,
            arr.size,
            arr.ty,
            arr.array_len,
            arr.array_stride
        ),
        (16, 48, UniformType::Float, 3, 16)
    );
    // mat3: three columns padded to vec4.
    assert_eq!(member(block, "m"), (64, 48, UniformType::Mat3));
    assert_eq!(member(block, "c"), (112, 8, UniformType::Vec2));
    assert_eq!(member(block, "i"), (128, 16, UniformType::IVec4));
    assert_eq!(member(block, "u"), (144, 4, UniformType::Uint));
    // 148 rounded up to 16.
    assert_eq!(block.size, 160);
    spirv_val("params.frag", &shader.spirv);
}

#[test]
fn defines_reach_the_preprocessor() {
    let source = "#version 450
layout(location = 0) out vec4 fragColor;
void main() { fragColor = vec4(SCALE); }
";
    assert!(compile(source, Stage::Fragment, "d.frag", &[]).is_err());
    compile(source, Stage::Fragment, "d.frag", &[("SCALE", "0.5")]).unwrap();
}

#[test]
fn vertex_and_compute_stages() {
    let vert = "#version 450
layout(location = 0) in vec2 pos;
void main() { gl_Position = vec4(pos, 0.0, 1.0); }
";
    let shader = compile(vert, Stage::Vertex, "q.vert", &[]).unwrap();
    assert_eq!(shader.stage, Stage::Vertex);
    spirv_val("q.vert", &shader.spirv);
    let comp = "#version 450
layout(local_size_x = 8) in;
layout(std430, binding = 0) buffer Data { float v[]; } data;
void main() { data.v[gl_GlobalInvocationID.x] *= 2.0; }
";
    let shader = compile(comp, Stage::Compute, "c.comp", &[]).unwrap();
    assert_eq!(shader.stage, Stage::Compute);
    // A storage buffer is not a uniform block.
    assert!(shader.uniform_blocks.is_empty());
}

#[test]
fn errors_name_the_file() {
    let err = compile(
        "#version 450\nvoid main() { nope; }\n",
        Stage::Fragment,
        "bad.frag",
        &[],
    )
    .unwrap_err();
    assert_eq!(err.file, "bad.frag");
    assert!(!err.message.is_empty());
    assert!(err.to_string().starts_with("bad.frag: "));
}

#[test]
fn stage_and_static_names() {
    assert_eq!(stage_for_path(Path::new("a/b.vert")), Some(Stage::Vertex));
    assert_eq!(
        stage_for_path(Path::new("frame.frag")),
        Some(Stage::Fragment)
    );
    assert_eq!(stage_for_path(Path::new("x.comp")), Some(Stage::Compute));
    assert_eq!(stage_for_path(Path::new("x.glsl")), None);
    assert_eq!(stage_for_path(Path::new("frag")), None);
    assert_eq!(compiler::static_name(Path::new("frame.frag")), "FRAME_FRAG");
    assert_eq!(
        compiler::static_name(Path::new("shaders/silhouette.frag")),
        "SILHOUETTE_FRAG"
    );
    assert_eq!(
        compiler::static_name(Path::new("sdf-rect.vert")),
        "SDF_RECT_VERT"
    );
    assert_eq!(
        compiler::static_name(Path::new("roundedRect.frag")),
        "ROUNDED_RECT_FRAG"
    );
    assert_eq!(compiler::static_name(Path::new("2d.frag")), "_2D_FRAG");
}

#[test]
fn builder_rejects_an_unknown_extension() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("builder-unknown");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shader.glsl");
    std::fs::write(&path, "#version 450\nvoid main() {}\n").unwrap();
    let err = Builder::new()
        .shader(&path)
        .write(&dir, "out.rs")
        .unwrap_err();
    assert_eq!(err.file, "shader.glsl");
    let missing = Builder::new()
        .shader(dir.join("missing.frag"))
        .write(&dir, "out.rs")
        .unwrap_err();
    assert!(missing.message.contains("cannot read"));
}

#[test]
fn builder_rewrites_only_on_change() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("builder-rewrite");
    std::fs::create_dir_all(&dir).unwrap();
    let build = || {
        Builder::new()
            .shader(fixture_path("wallpaper.frag"))
            .shader_with(fixture_path("silhouette.frag"), Stage::Fragment, "ICON")
            .write(&dir, "shaders.rs")
            .unwrap()
    };
    let path = build();
    assert_eq!(path, dir.join("shaders.rs"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(
        "// Generated by hypertk-shaders 0.0.1 from wallpaper.frag, silhouette.frag. \
         Do not edit.\n"
    ));
    assert!(text.contains("pub static WALLPAPER_FRAG: ::hypertk_shaders::ShaderModule"));
    assert!(text.contains("pub static ICON: ::hypertk_shaders::ShaderModule"));
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    build();
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
}

static BLOCK: UniformBlock = UniformBlock {
    name: "buf",
    set: 0,
    binding: 0,
    size: 112,
    members: &[
        UniformMember {
            name: "qt_Matrix",
            offset: 0,
            size: 64,
            ty: UniformType::Mat4,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "qt_Opacity",
            offset: 64,
            size: 4,
            ty: UniformType::Float,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "count",
            offset: 68,
            size: 4,
            ty: UniformType::Int,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "flags",
            offset: 72,
            size: 4,
            ty: UniformType::Uint,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "on",
            offset: 76,
            size: 4,
            ty: UniformType::Bool,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "size",
            offset: 80,
            size: 8,
            ty: UniformType::Vec2,
            array_len: 0,
            array_stride: 0,
        },
        UniformMember {
            name: "dir",
            offset: 96,
            size: 12,
            ty: UniformType::Vec3,
            array_len: 0,
            array_stride: 0,
        },
    ],
};

fn f32_at(data: &[u8], offset: usize) -> f32 {
    f32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap())
}

#[test]
fn uniform_writer_writes_by_name_and_type() {
    let mut data = vec![0u8; 112];
    let mut w = UniformWriter::new(&BLOCK, &mut data);
    let m = [
        [1.0, 2.0, 3.0, 4.0],
        [5.0, 6.0, 7.0, 8.0],
        [9.0, 10.0, 11.0, 12.0],
        [13.0, 14.0, 15.0, 16.0],
    ];
    assert!(w.set_mat4("qt_Matrix", m));
    assert!(w.set_f32("qt_Opacity", 0.5));
    assert!(w.set_i32("count", -3));
    assert!(w.set_u32("flags", 7));
    assert!(w.set_bool("on", true));
    assert!(w.set_vec2("size", [10.0, 20.0]));
    assert!(w.set_vec3("dir", [0.25, 0.5, 0.75]));
    // Wrong type or unknown name: nothing written.
    assert!(!w.set_f32("count", 1.0));
    assert!(!w.set_vec4("dir", [1.0; 4]));
    assert!(!w.set_f32("missing", 1.0));
    assert_eq!(w.block().name, "buf");
    let data = w.data();
    // Column-major: column 1, row 2 is element 6 (offset 24).
    assert_eq!(f32_at(data, 24), 7.0);
    assert_eq!(f32_at(data, 60), 16.0);
    assert_eq!(f32_at(data, 64), 0.5);
    assert_eq!(i32::from_ne_bytes(data[68..72].try_into().unwrap()), -3);
    assert_eq!(u32::from_ne_bytes(data[72..76].try_into().unwrap()), 7);
    assert_eq!(u32::from_ne_bytes(data[76..80].try_into().unwrap()), 1);
    assert_eq!(f32_at(data, 84), 20.0);
    assert_eq!(f32_at(data, 104), 0.75);
    // The padding after vec2 and vec3 stays untouched.
    assert!(data[88..96].iter().all(|&b| b == 0));
    assert!(data[108..112].iter().all(|&b| b == 0));
}

#[test]
fn uniform_writer_refuses_a_short_buffer() {
    let mut data = vec![0u8; 100];
    let mut w = UniformWriter::new(&BLOCK, &mut data);
    assert!(w.set_f32("qt_Opacity", 1.0));
    assert!(!w.set_vec3("dir", [1.0; 3]));
}

#[test]
fn runtime_lookups() {
    use hypertk_shaders::{ShaderModule, TextureBinding};
    static TEXTURES: [TextureBinding; 1] = [TextureBinding {
        name: "source",
        set: 0,
        texture_binding: 1,
        sampler_binding: 1,
    }];
    static MODULE: ShaderModule = ShaderModule {
        name: "x.frag",
        stage: Stage::Fragment,
        entry_point: "main",
        spirv: &[],
        uniform_blocks: std::slice::from_ref(&BLOCK),
        textures: &TEXTURES,
    };
    assert_eq!(MODULE.block(0).map(|b| b.name), Some("buf"));
    assert!(MODULE.block(1).is_none());
    assert_eq!(MODULE.texture("source").map(|t| t.texture_binding), Some(1));
    assert!(MODULE.texture("other").is_none());
    assert_eq!(BLOCK.member("on").map(|m| m.offset), Some(76));
    assert!(BLOCK.member("off").is_none());
}
