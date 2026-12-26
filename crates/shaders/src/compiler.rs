//! HyperTK, no upstream counterpart: the build-time compiler (feature
//! `compiler`): GLSL 450 to SPIR-V with naga 30, reflection, and the
//! generated Rust tables.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::{Stage, UniformType};

/// A compile error with its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The shader file (or the name given to [`compile`]).
    pub file: String,
    /// naga's message with the source location.
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.message)
    }
}

impl std::error::Error for Error {}

/// An owned [`crate::UniformMember`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Name.
    pub name: String,
    /// Byte offset.
    pub offset: u32,
    /// Size in bytes.
    pub size: u32,
    /// Element type.
    pub ty: UniformType,
    /// Array length, 0 when not an array.
    pub array_len: u32,
    /// Array stride, 0 when not an array.
    pub array_stride: u32,
}

/// An owned [`crate::UniformBlock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Block name.
    pub name: String,
    /// Descriptor set.
    pub set: u32,
    /// Binding.
    pub binding: u32,
    /// Size in bytes, rounded up to 16.
    pub size: u32,
    /// Members.
    pub members: Vec<Member>,
}

/// An owned [`crate::TextureBinding`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Texture {
    /// The sampler's source name.
    pub name: String,
    /// Descriptor set.
    pub set: u32,
    /// Binding of the image.
    pub texture_binding: u32,
    /// Binding of the sampler.
    pub sampler_binding: u32,
}

/// The result of [`compile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledShader {
    /// The stage.
    pub stage: Stage,
    /// The entry point.
    pub entry_point: String,
    /// SPIR-V words.
    pub spirv: Vec<u32>,
    /// Uniform blocks.
    pub uniform_blocks: Vec<Block>,
    /// Textures.
    pub textures: Vec<Texture>,
}

/// The stage of a file by its extension: `.vert`, `.frag`, `.comp`.
pub fn stage_for_path(path: &Path) -> Option<Stage> {
    match path.extension()?.to_str()? {
        "vert" => Some(Stage::Vertex),
        "frag" => Some(Stage::Fragment),
        "comp" => Some(Stage::Compute),
        _ => None,
    }
}

/// The combined image sampler types the adaptation knows, with the texture
/// type that replaces each.
const COMBINED_SAMPLERS: &[(&str, &str)] = &[
    ("sampler2D", "texture2D"),
    ("sampler2DArray", "texture2DArray"),
    ("sampler3D", "texture3D"),
    ("samplerCube", "textureCube"),
];

/// A parsed `layout(...) uniform samplerXX name;` line.
struct SamplerDeclaration<'a> {
    indent: &'a str,
    layout: &'a str,
    sampler_type: &'a str,
    texture_type: &'a str,
    name: &'a str,
    trailing: &'a str,
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a layout qualifier list (the text between the parentheses)
/// names a binding.
fn has_binding(qualifiers: &str) -> bool {
    qualifiers.split(',').any(|q| {
        let mut parts = q.splitn(2, '=');
        parts.next().is_some_and(|key| key.trim() == "binding")
            && parts.next().is_some_and(|value| !value.trim().is_empty())
    })
}

/// Parses one source line as a combined sampler declaration with a binding.
fn parse_sampler_line(line: &str) -> Option<SamplerDeclaration<'_>> {
    let body = line.trim_start();
    let indent = &line[..line.len() - body.len()];
    let after_keyword = body.strip_prefix("layout")?.trim_start();
    let qualifiers_start = after_keyword.strip_prefix('(')?;
    let close = qualifiers_start.find(')')?;
    if !has_binding(&qualifiers_start[..close]) {
        return None;
    }
    let layout_len = body.len() - qualifiers_start.len() + close + 1;
    let layout = &body[..layout_len];
    let rest = &body[layout_len..];
    let semicolon = rest.find(';')?;
    let trailing = rest[semicolon + 1..].trim();
    if !(trailing.is_empty() || trailing.starts_with("//")) {
        return None;
    }
    let mut words = rest[..semicolon].split_whitespace();
    if words.next()? != "uniform" {
        return None;
    }
    let mut ty = words.next()?;
    if matches!(ty, "lowp" | "mediump" | "highp") {
        ty = words.next()?;
    }
    let &(sampler_type, texture_type) = COMBINED_SAMPLERS.iter().find(|(s, _)| *s == ty)?;
    let name = words.next()?;
    if !is_identifier(name) || words.next().is_some() {
        return None;
    }
    Some(SamplerDeclaration {
        indent,
        layout,
        sampler_type,
        texture_type,
        name,
        trailing,
    })
}

/// Rewrites every `layout(binding = N) uniform sampler2D X;` (naga's GLSL
/// frontend has no combined image samplers) into
/// `layout(binding = N) uniform texture2D X_texture;`,
/// `layout(binding = N) uniform sampler X_sampler;` and
/// `#define X sampler2D(X_texture, X_sampler)`. Other text is unchanged.
///
/// The layout qualifiers are kept as written (a `set` stays), so the image
/// and the sampler share the binding of one combined image sampler
/// descriptor. The first two declarations stay on the original line (with
/// its trailing comment); the `#define` follows on a line of its own.
/// `sampler2DArray`, `sampler3D` and `samplerCube` are rewritten the same
/// way.
pub fn adapt_combined_samplers(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let (text, ending) = match line.strip_suffix("\r\n") {
            Some(text) => (text, "\r\n"),
            None => match line.strip_suffix('\n') {
                Some(text) => (text, "\n"),
                None => (line, ""),
            },
        };
        let Some(d) = parse_sampler_line(text) else {
            out.push_str(line);
            continue;
        };
        let newline = if ending.is_empty() { "\n" } else { ending };
        out.push_str(&format!(
            "{indent}{layout} uniform {texture_type} {name}_texture; \
             {layout} uniform sampler {name}_sampler;",
            indent = d.indent,
            layout = d.layout,
            texture_type = d.texture_type,
            name = d.name,
        ));
        if !d.trailing.is_empty() {
            out.push(' ');
            out.push_str(d.trailing);
        }
        out.push_str(newline);
        out.push_str(&format!(
            "#define {name} {sampler_type}({name}_texture, {name}_sampler){ending}",
            name = d.name,
            sampler_type = d.sampler_type,
        ));
    }
    out
}

/// Compiles GLSL 450: the adaptation above, naga's GLSL frontend with
/// `defines`, validation (the binding-collision check off, since the
/// adapted image and sampler share a binding), SPIR-V 1.3 out for Vulkan
/// 1.3, and reflection.
pub fn compile(
    source: &str,
    stage: Stage,
    file_name: &str,
    defines: &[(&str, &str)],
) -> Result<CompiledShader, Error> {
    compile_inner(source, stage, file_name, defines, false)
}

fn compile_inner(
    source: &str,
    stage: Stage,
    file_name: &str,
    defines: &[(&str, &str)],
    debug: bool,
) -> Result<CompiledShader, Error> {
    let error = |message: String| Error {
        file: file_name.to_owned(),
        message,
    };
    let adapted = adapt_combined_samplers(source);

    let naga_stage = match stage {
        Stage::Vertex => naga::ShaderStage::Vertex,
        Stage::Fragment => naga::ShaderStage::Fragment,
        Stage::Compute => naga::ShaderStage::Compute,
    };
    let mut options = naga::front::glsl::Options::from(naga_stage);
    for (name, value) in defines {
        options
            .defines
            .insert((*name).to_owned(), (*value).to_owned());
    }
    let module = naga::front::glsl::Frontend::default()
        .parse(&options, &adapted)
        .map_err(|e| error(e.emit_to_string_with_path(&adapted, file_name)))?;

    let flags = naga::valid::ValidationFlags::all() - naga::valid::ValidationFlags::BINDINGS;
    let info = naga::valid::Validator::new(flags, naga::back::spv::supported_capabilities())
        .validate(&module)
        .map_err(|e| error(e.emit_to_string_with_path(&adapted, file_name)))?;

    let mut spv_flags = naga::back::spv::WriterFlags::empty();
    if debug {
        spv_flags |= naga::back::spv::WriterFlags::DEBUG;
    }
    let spv_options = naga::back::spv::Options {
        lang_version: (1, 3),
        flags: spv_flags,
        // With an empty binding map this keeps every (set, binding) as the
        // shader writes it, which is what the reflection reports.
        fake_missing_bindings: true,
        zero_initialize_workgroup_memory:
            naga::back::spv::ZeroInitializeWorkgroupMemoryMode::Native,
        ..Default::default()
    };
    let entry_point = module
        .entry_points
        .iter()
        .find(|ep| ep.stage == naga_stage)
        .map(|ep| ep.name.clone())
        .ok_or_else(|| error("no entry point for the stage".to_owned()))?;
    let pipeline = naga::back::spv::PipelineOptions {
        shader_stage: naga_stage,
        entry_point: entry_point.clone(),
    };
    let spirv = naga::back::spv::write_vec(&module, &info, &spv_options, Some(&pipeline))
        .map_err(|e| error(format!("SPIR-V output: {e}")))?;

    let (uniform_blocks, textures) = reflect(&module).map_err(error)?;
    Ok(CompiledShader {
        stage,
        entry_point,
        spirv,
        uniform_blocks,
        textures,
    })
}

/// The uniform blocks and textures of a module, each sorted by set and
/// binding.
fn reflect(module: &naga::Module) -> Result<(Vec<Block>, Vec<Texture>), String> {
    let mut blocks = Vec::new();
    let mut images = Vec::new();
    let mut samplers = Vec::new();
    for (_, var) in module.global_variables.iter() {
        let Some(binding) = var.binding else {
            continue;
        };
        let ty = &module.types[var.ty];
        match (var.space, &ty.inner) {
            (naga::AddressSpace::Uniform, naga::TypeInner::Struct { members, span }) => {
                let name = ty
                    .name
                    .clone()
                    .or_else(|| var.name.clone())
                    .unwrap_or_default();
                let members = members
                    .iter()
                    .map(|m| reflect_member(module, m))
                    .collect::<Result<Vec<_>, _>>()?;
                blocks.push(Block {
                    name,
                    set: binding.group,
                    binding: binding.binding,
                    size: span.div_ceil(16) * 16,
                    members,
                });
            }
            (naga::AddressSpace::Handle, naga::TypeInner::Image { .. }) => {
                images.push((var.name.clone().unwrap_or_default(), binding));
            }
            (naga::AddressSpace::Handle, naga::TypeInner::Sampler { .. }) => {
                samplers.push((var.name.clone().unwrap_or_default(), binding));
            }
            _ => {}
        }
    }
    blocks.sort_by_key(|b| (b.set, b.binding));

    let mut textures: Vec<Texture> = images
        .iter()
        .map(|(name, binding)| {
            // An adapted `sampler2D X` is `X_texture` plus `X_sampler`; a
            // separate `texture2D` without a matching sampler keeps its
            // name and is sampled through whatever sampler the shader names.
            let base = name.strip_suffix("_texture").unwrap_or(name);
            let sampler = samplers.iter().find(|(s, b)| {
                s.strip_suffix("_sampler") == Some(base) && b.group == binding.group
            });
            Texture {
                name: base.to_owned(),
                set: binding.group,
                texture_binding: binding.binding,
                sampler_binding: sampler.map_or(binding.binding, |(_, b)| b.binding),
            }
        })
        .collect();
    textures.sort_by_key(|t| (t.set, t.texture_binding));
    Ok((blocks, textures))
}

fn reflect_member(module: &naga::Module, member: &naga::StructMember) -> Result<Member, String> {
    let name = member.name.clone().unwrap_or_default();
    let (ty, size, array_len, array_stride) = match module.types[member.ty].inner {
        naga::TypeInner::Array { base, size, stride } => {
            let len = match size {
                naga::ArraySize::Constant(len) => len.get(),
                _ => {
                    return Err(format!(
                        "uniform member {name}: arrays need a constant size"
                    ));
                }
            };
            let (ty, _) = uniform_type(module, base)
                .ok_or_else(|| format!("uniform member {name}: unsupported array element type"))?;
            (ty, len * stride, len, stride)
        }
        _ => {
            let (ty, size) = uniform_type(module, member.ty)
                .ok_or_else(|| format!("uniform member {name}: unsupported type"))?;
            (ty, size, 0, 0)
        }
    };
    Ok(Member {
        name,
        offset: member.offset,
        size,
        ty,
        array_len,
        array_stride,
    })
}

/// The type of a non-array member and its std140 size (matrices: columns
/// padded to 16 bytes).
fn uniform_type(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Option<(UniformType, u32)> {
    use naga::{ScalarKind, TypeInner, VectorSize};
    let vector = |kind: ScalarKind, size: VectorSize| -> Option<UniformType> {
        use UniformType::*;
        Some(match (kind, size) {
            (ScalarKind::Float, VectorSize::Bi) => Vec2,
            (ScalarKind::Float, VectorSize::Tri) => Vec3,
            (ScalarKind::Float, VectorSize::Quad) => Vec4,
            (ScalarKind::Sint, VectorSize::Bi) => IVec2,
            (ScalarKind::Sint, VectorSize::Tri) => IVec3,
            (ScalarKind::Sint, VectorSize::Quad) => IVec4,
            (ScalarKind::Uint, VectorSize::Bi) => UVec2,
            (ScalarKind::Uint, VectorSize::Tri) => UVec3,
            (ScalarKind::Uint, VectorSize::Quad) => UVec4,
            _ => return None,
        })
    };
    match module.types[ty].inner {
        TypeInner::Scalar(scalar) if scalar.width == 4 || scalar.kind == ScalarKind::Bool => {
            let ty = match scalar.kind {
                ScalarKind::Float => UniformType::Float,
                ScalarKind::Sint => UniformType::Int,
                ScalarKind::Uint => UniformType::Uint,
                ScalarKind::Bool => UniformType::Bool,
                _ => return None,
            };
            Some((ty, 4))
        }
        TypeInner::Vector { size, scalar } if scalar.width == 4 => {
            Some((vector(scalar.kind, size)?, size as u32 * 4))
        }
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } if scalar.width == 4 && columns == rows => {
            let ty = match columns {
                VectorSize::Bi => UniformType::Mat2,
                VectorSize::Tri => UniformType::Mat3,
                VectorSize::Quad => UniformType::Mat4,
            };
            Some((ty, columns as u32 * 16))
        }
        TypeInner::Struct { span, .. } => Some((UniformType::Struct, span)),
        _ => None,
    }
}

fn stage_path(stage: Stage) -> &'static str {
    match stage {
        Stage::Vertex => "Vertex",
        Stage::Fragment => "Fragment",
        Stage::Compute => "Compute",
    }
}

fn uniform_type_path(ty: UniformType) -> String {
    format!("{ty:?}")
}

/// The Rust item for one compiled shader:
/// `pub static <NAME>: ::hypertk_shaders::ShaderModule = ...;` with the
/// SPIR-V as a `u32` array literal.
pub fn generate_item(static_name: &str, file_name: &str, shader: &CompiledShader) -> String {
    use std::fmt::Write as _;
    const P: &str = "::hypertk_shaders";
    let mut s = String::new();
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "pub static {static_name}: {P}::ShaderModule = {P}::ShaderModule {{"
    );
    let _ = writeln!(s, "    name: {file_name:?},");
    let _ = writeln!(s, "    stage: {P}::Stage::{},", stage_path(shader.stage));
    let _ = writeln!(s, "    entry_point: {:?},", shader.entry_point);
    s.push_str("    spirv: &[");
    for (i, word) in shader.spirv.iter().enumerate() {
        if i % 8 == 0 {
            s.push_str("\n        ");
        } else {
            s.push(' ');
        }
        let _ = write!(s, "0x{word:08x},");
    }
    s.push_str("\n    ],\n    uniform_blocks: &[\n");
    for block in &shader.uniform_blocks {
        let _ = writeln!(s, "        {P}::UniformBlock {{");
        let _ = writeln!(s, "            name: {:?},", block.name);
        let _ = writeln!(s, "            set: {},", block.set);
        let _ = writeln!(s, "            binding: {},", block.binding);
        let _ = writeln!(s, "            size: {},", block.size);
        s.push_str("            members: &[\n");
        for m in &block.members {
            let _ = writeln!(
                s,
                "                {P}::UniformMember {{ name: {:?}, offset: {}, size: {}, \
                 ty: {P}::UniformType::{}, array_len: {}, array_stride: {} }},",
                m.name,
                m.offset,
                m.size,
                uniform_type_path(m.ty),
                m.array_len,
                m.array_stride
            );
        }
        s.push_str("            ],\n        },\n");
    }
    s.push_str("    ],\n    textures: &[\n");
    for t in &shader.textures {
        let _ = writeln!(
            s,
            "        {P}::TextureBinding {{ name: {:?}, set: {}, texture_binding: {}, \
             sampler_binding: {} }},",
            t.name, t.set, t.texture_binding, t.sampler_binding
        );
    }
    s.push_str("    ],\n};\n");
    s
}

/// The static name of a shader file: its file name in upper snake case
/// (`frame.frag` → `FRAME_FRAG`, `silhouette.frag` → `SILHOUETTE_FRAG`).
pub fn static_name(path: &Path) -> String {
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::with_capacity(file.len() + 1);
    let mut prev_lower = false;
    for c in file.chars() {
        if c.is_ascii_alphanumeric() {
            // camelCase boundaries become underscores too.
            if c.is_ascii_uppercase() && prev_lower {
                out.push('_');
            }
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
            out.push(c.to_ascii_uppercase());
        } else {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            prev_lower = false;
        }
    }
    let trimmed = out.trim_end_matches('_');
    if trimmed.starts_with(|c: char| c.is_ascii_digit()) || trimmed.is_empty() {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Compiles a set of shaders from a build script and writes one Rust file
/// with their tables. Prints `cargo::rerun-if-changed` for every source.
#[derive(Clone, Debug, Default)]
pub struct Builder {
    shaders: Vec<(PathBuf, Option<Stage>, Option<String>)>,
    defines: Vec<(String, String)>,
}

impl Builder {
    /// An empty builder.
    pub fn new() -> Builder {
        Builder::default()
    }

    /// Adds a shader; the stage comes from the extension.
    pub fn shader(mut self, path: impl AsRef<Path>) -> Builder {
        self.shaders.push((path.as_ref().to_owned(), None, None));
        self
    }

    /// Adds a shader with an explicit stage and static name.
    pub fn shader_with(
        mut self,
        path: impl AsRef<Path>,
        stage: Stage,
        static_name: &str,
    ) -> Builder {
        self.shaders.push((
            path.as_ref().to_owned(),
            Some(stage),
            Some(static_name.to_owned()),
        ));
        self
    }

    /// Adds a preprocessor define for every shader.
    pub fn define(mut self, name: &str, value: &str) -> Builder {
        self.defines.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Compiles everything and writes `<out_dir>/<file_name>`; returns its
    /// path. The file is rewritten only when its content changes.
    pub fn write(self, out_dir: &Path, file_name: &str) -> Result<PathBuf, Error> {
        let defines: Vec<(&str, &str)> = self
            .defines
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        // Debug labels (OpName) only in debug builds of the crate that owns
        // the shaders; cargo tells build scripts the profile in PROFILE.
        let debug = std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
        let mut file_names = Vec::new();
        let mut items = String::new();
        for (path, stage, name) in &self.shaders {
            println!("cargo::rerun-if-changed={}", path.display());
            let display = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let stage = match stage.or_else(|| stage_for_path(path)) {
                Some(stage) => stage,
                None => {
                    return Err(Error {
                        file: display,
                        message: "unknown shader stage: use .vert, .frag or .comp, or \
                                  Builder::shader_with"
                            .to_owned(),
                    });
                }
            };
            let source = std::fs::read_to_string(path).map_err(|e| Error {
                file: path.display().to_string(),
                message: format!("cannot read the shader: {e}"),
            })?;
            let shader = compile_inner(&source, stage, &display, &defines, debug)?;
            let static_name = name.clone().unwrap_or_else(|| static_name(path));
            items.push('\n');
            items.push_str(&generate_item(&static_name, &display, &shader));
            file_names.push(display);
        }
        let mut content = format!(
            "// Generated by hypertk-shaders {} from {}. Do not edit.\n",
            env!("CARGO_PKG_VERSION"),
            file_names.join(", ")
        );
        content.push_str(&items);

        let out_path = out_dir.join(file_name);
        let unchanged = std::fs::read(&out_path).is_ok_and(|old| old == content.as_bytes());
        if !unchanged {
            std::fs::write(&out_path, content).map_err(|e| Error {
                file: out_path.display().to_string(),
                message: format!("cannot write the generated file: {e}"),
            })?;
        }
        Ok(out_path)
    }
}
