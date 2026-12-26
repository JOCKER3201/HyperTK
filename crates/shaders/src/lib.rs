// HyperTK, no upstream counterpart.
//! Build-time GLSL to SPIR-V for HyperTK, with uniform block reflection.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/API.md, section 5.
//!
//! Two halves:
//!
//! * the runtime tables ([`ShaderModule`], [`UniformBlock`], ...), always
//!   available and free of dependencies: a build script generates `static`
//!   items of these types, and the renderer reads them;
//! * the compiler (feature `compiler`, for `[build-dependencies]`): GLSL 450
//!   to SPIR-V with `naga`, reflection of the uniform blocks and textures,
//!   the combined-sampler adaptation, and a [`compiler::Builder`] that writes
//!   the generated Rust file.
//!
//! ```ignore
//! // build.rs of a crate with shaders
//! hypertk_shaders::compiler::Builder::new()
//!     .shader("shaders/frame.frag")
//!     .write(&std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()), "shaders.rs")?;
//! // src/lib.rs
//! include!(concat!(env!("OUT_DIR"), "/shaders.rs")); // pub static FRAME_FRAG: ShaderModule = ...;
//! ```

#![forbid(unsafe_code)]

#[cfg(feature = "compiler")]
pub mod compiler;

/// A shader stage.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage {
    /// Vertex shader (`.vert`).
    Vertex,
    /// Fragment shader (`.frag`).
    Fragment,
    /// Compute shader (`.comp`).
    Compute,
}

/// The type of a uniform block member (std140).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UniformType {
    /// `float`.
    Float,
    /// `vec2`.
    Vec2,
    /// `vec3`.
    Vec3,
    /// `vec4`.
    Vec4,
    /// `int`.
    Int,
    /// `ivec2`.
    IVec2,
    /// `ivec3`.
    IVec3,
    /// `ivec4`.
    IVec4,
    /// `uint`.
    Uint,
    /// `uvec2`.
    UVec2,
    /// `uvec3`.
    UVec3,
    /// `uvec4`.
    UVec4,
    /// `bool` (4 bytes in std140).
    Bool,
    /// `mat2` (columns padded to vec4 in std140).
    Mat2,
    /// `mat3` (columns padded to vec4 in std140).
    Mat3,
    /// `mat4`.
    Mat4,
    /// A nested struct (its members are not reflected one by one).
    Struct,
}

/// One member of a uniform block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UniformMember {
    /// The member name as written in GLSL.
    pub name: &'static str,
    /// Byte offset in the block (std140).
    pub offset: u32,
    /// Size in bytes (all elements for arrays).
    pub size: u32,
    /// Element type.
    pub ty: UniformType,
    /// Array length, 0 when not an array.
    pub array_len: u32,
    /// Array stride in bytes, 0 when not an array.
    pub array_stride: u32,
}

/// A uniform block (`layout(std140, binding = N) uniform buf { ... }`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UniformBlock {
    /// The block name (`buf`).
    pub name: &'static str,
    /// Descriptor set (0 unless the shader says otherwise).
    pub set: u32,
    /// Binding.
    pub binding: u32,
    /// Size in bytes, rounded up to 16.
    pub size: u32,
    /// The members in declaration order.
    pub members: &'static [UniformMember],
}

impl UniformBlock {
    /// A member by name.
    pub fn member(&self, name: &str) -> Option<&UniformMember> {
        self.members.iter().find(|m| m.name == name)
    }
}

/// A texture the shader samples: a GLSL `sampler2D` (after the
/// combined-sampler adaptation, a `texture2D` and a `sampler`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TextureBinding {
    /// The sampler's name in the shader source (`source`).
    pub name: &'static str,
    /// Descriptor set.
    pub set: u32,
    /// Binding of the image (`<name>_texture`).
    pub texture_binding: u32,
    /// Binding of the sampler (`<name>_sampler`). Equal to
    /// `texture_binding` when both alias one combined image sampler
    /// descriptor (`VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER`).
    pub sampler_binding: u32,
}

/// A compiled shader with its reflection, as a build script generates it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShaderModule {
    /// The source file name (`frame.frag`).
    pub name: &'static str,
    /// The stage.
    pub stage: Stage,
    /// The entry point (`main`).
    pub entry_point: &'static str,
    /// SPIR-V words.
    pub spirv: &'static [u32],
    /// Uniform blocks, by binding.
    pub uniform_blocks: &'static [UniformBlock],
    /// Textures, by binding.
    pub textures: &'static [TextureBinding],
}

impl ShaderModule {
    /// The uniform block at `binding` (set 0).
    pub fn block(&self, binding: u32) -> Option<&UniformBlock> {
        self.uniform_blocks
            .iter()
            .find(|b| b.set == 0 && b.binding == binding)
    }

    /// The texture whose source name is `name`.
    pub fn texture(&self, name: &str) -> Option<&TextureBinding> {
        self.textures.iter().find(|t| t.name == name)
    }
}

/// The native-endian bytes of `values` (uniform buffers are host memory the
/// device reads in its own byte order, which is the host's on every target
/// HyperTK supports).
fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// Writes members of a uniform block into its byte image by name (Qt's
/// `ShaderEffect` property matching). Each setter returns `false` (and
/// writes nothing) when the member does not exist or has another type.
pub struct UniformWriter<'a> {
    block: &'a UniformBlock,
    data: &'a mut [u8],
}

impl<'a> UniformWriter<'a> {
    /// A writer over `data`, which must be at least `block.size` bytes.
    pub fn new(block: &'a UniformBlock, data: &'a mut [u8]) -> UniformWriter<'a> {
        UniformWriter { block, data }
    }

    /// `float`.
    pub fn set_f32(&mut self, name: &str, value: f32) -> bool {
        self.write(name, UniformType::Float, &value.to_ne_bytes())
    }

    /// `vec2`.
    pub fn set_vec2(&mut self, name: &str, value: [f32; 2]) -> bool {
        self.write(name, UniformType::Vec2, &floats(&value))
    }

    /// `vec3`.
    pub fn set_vec3(&mut self, name: &str, value: [f32; 3]) -> bool {
        self.write(name, UniformType::Vec3, &floats(&value))
    }

    /// `vec4` (colours: premultiplied or straight as the shader expects).
    pub fn set_vec4(&mut self, name: &str, value: [f32; 4]) -> bool {
        self.write(name, UniformType::Vec4, &floats(&value))
    }

    /// `int`.
    pub fn set_i32(&mut self, name: &str, value: i32) -> bool {
        self.write(name, UniformType::Int, &value.to_ne_bytes())
    }

    /// `uint`.
    pub fn set_u32(&mut self, name: &str, value: u32) -> bool {
        self.write(name, UniformType::Uint, &value.to_ne_bytes())
    }

    /// `bool`.
    pub fn set_bool(&mut self, name: &str, value: bool) -> bool {
        self.write(name, UniformType::Bool, &u32::from(value).to_ne_bytes())
    }

    /// `mat4`, column-major.
    pub fn set_mat4(&mut self, name: &str, value: [[f32; 4]; 4]) -> bool {
        self.write(name, UniformType::Mat4, &floats(value.as_flattened()))
    }

    /// Writes `bytes` at the member's offset when it exists with type `ty`
    /// as a single value (not an array) and fits the data.
    fn write(&mut self, name: &str, ty: UniformType, bytes: &[u8]) -> bool {
        let Some(member) = self.block.member(name) else {
            return false;
        };
        if member.ty != ty || member.array_len != 0 {
            return false;
        }
        let start = member.offset as usize;
        let Some(target) = self.data.get_mut(start..start + bytes.len()) else {
            return false;
        };
        target.copy_from_slice(bytes);
        true
    }

    /// The block written to.
    pub fn block(&self) -> &UniformBlock {
        self.block
    }

    /// The bytes written to.
    pub fn data(&self) -> &[u8] {
        self.data
    }
}
