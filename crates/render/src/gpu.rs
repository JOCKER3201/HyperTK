//! HyperTK, no upstream counterpart: the renderer's Vulkan objects that
//! live as long as it does: descriptor set layouts, the shared pipeline
//! layout, shader modules, samplers, descriptor pools and the pipelines
//! (created on first use per colour format, through the context's pipeline
//! cache).

use std::collections::HashMap;

use hypertk_shaders::ShaderModule;
use hyperwm_vulkan::{Context, ash, vk};

use crate::Error;
use crate::shaders;

/// The primitive pipelines.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum PipelineKind {
    /// SDF rectangles, gradients, borders, analytic shadows (blended).
    Rect,
    /// Textured quads: images, glyphs, layer composites (blended).
    Image,
    /// Dual Kawase downsampling (no blending).
    BlurDown,
    /// Dual Kawase upsampling (no blending).
    BlurUp,
}

/// Sampler variants, an index into [`Gpu::samplers`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub(crate) struct SamplerKey {
    pub linear: bool,
    pub repeat_u: bool,
    pub repeat_v: bool,
    pub mipmap: bool,
}

impl SamplerKey {
    pub const LINEAR_CLAMP: SamplerKey = SamplerKey {
        linear: true,
        repeat_u: false,
        repeat_v: false,
        mipmap: false,
    };

    fn index(self) -> usize {
        usize::from(self.linear)
            | (usize::from(self.repeat_u) << 1)
            | (usize::from(self.repeat_v) << 2)
            | (usize::from(self.mipmap) << 3)
    }

    fn from_index(i: usize) -> SamplerKey {
        SamplerKey {
            linear: i & 1 != 0,
            repeat_u: i & 2 != 0,
            repeat_v: i & 4 != 0,
            mipmap: i & 8 != 0,
        }
    }
}

const SAMPLER_COUNT: usize = 16;

/// A descriptor set from one of the texture pools.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TextureSet {
    pub set: vk::DescriptorSet,
    pool: usize,
}

/// The descriptor set layout and pipeline layout of one shader-node module.
pub(crate) struct NodeLayout {
    pub set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pub fragment: vk::ShaderModule,
    /// Size of the uniform range bound at binding 0.
    pub uniform_size: u32,
    /// Descriptor counts per type, for the per-frame pools.
    pub bindings: Vec<NodeBinding>,
}

/// One texture binding of a shader-node module.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NodeBinding {
    pub texture_binding: u32,
    pub sampler_binding: u32,
}

pub(crate) struct Gpu {
    pub ctx: Context,
    pub device: ash::Device,
    pub frame_set_layout: vk::DescriptorSetLayout,
    pub texture_set_layout: vk::DescriptorSetLayout,
    pub sampler_set_layout: vk::DescriptorSetLayout,
    pub prim_layout: vk::PipelineLayout,
    prim_vert: vk::ShaderModule,
    rect_frag: vk::ShaderModule,
    image_frag: vk::ShaderModule,
    blur_down_frag: vk::ShaderModule,
    blur_up_frag: vk::ShaderModule,
    quad_vert: vk::ShaderModule,
    pipelines: HashMap<(PipelineKind, vk::Format), vk::Pipeline>,
    node_layouts: HashMap<usize, NodeLayout>,
    node_pipelines: HashMap<(usize, vk::Format, bool), vk::Pipeline>,
    samplers: Vec<vk::Sampler>,
    sampler_sets: Vec<vk::DescriptorSet>,
    static_pool: vk::DescriptorPool,
    texture_pools: Vec<vk::DescriptorPool>,
    texture_pool_size: u32,
    pub min_uniform_alignment: u64,
    pub max_image_dimension: u32,
}

/// Creates a shader module from SPIR-V.
fn shader_module(device: &ash::Device, module: &ShaderModule) -> Result<vk::ShaderModule, Error> {
    if module.spirv.is_empty() {
        return Err(Error::Unsupported(format!(
            "shader {} has no SPIR-V",
            module.name
        )));
    }
    let info = vk::ShaderModuleCreateInfo::default().code(module.spirv);
    // SAFETY: the device is alive and the code is SPIR-V produced by naga's
    // validated SPIR-V writer.
    Ok(unsafe { device.create_shader_module(&info, None) }?)
}

fn set_layout(
    device: &ash::Device,
    bindings: &[vk::DescriptorSetLayoutBinding<'_>],
) -> Result<vk::DescriptorSetLayout, Error> {
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings);
    // SAFETY: valid create info on a live device.
    Ok(unsafe { device.create_descriptor_set_layout(&info, None) }?)
}

impl Gpu {
    pub fn new(ctx: &Context, max_textures: u32) -> Result<Gpu, Error> {
        let device = ctx.device().clone();
        let fragment_and_vertex = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let frame_set_layout = set_layout(
            &device,
            &[
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(fragment_and_vertex),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            ],
        )?;
        let texture_set_layout = set_layout(
            &device,
            &[vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)],
        )?;
        let sampler_set_layout = set_layout(
            &device,
            &[vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)],
        )?;
        let set_layouts = [
            frame_set_layout,
            texture_set_layout,
            sampler_set_layout,
            texture_set_layout,
        ];
        let layout_info = vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts);
        // SAFETY: the set layouts were created above on this device.
        let prim_layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;

        let prim_vert = shader_module(&device, &shaders::PRIM_VERT)?;
        let rect_frag = shader_module(&device, &shaders::RECT_FRAG)?;
        let image_frag = shader_module(&device, &shaders::IMAGE_FRAG)?;
        let blur_down_frag = shader_module(&device, &shaders::BLUR_DOWN_FRAG)?;
        let blur_up_frag = shader_module(&device, &shaders::BLUR_UP_FRAG)?;
        let quad_vert = shader_module(&device, &shaders::QUAD_VERT)?;

        // SAFETY: the physical device belongs to the context's instance.
        let properties = unsafe {
            ctx.instance()
                .get_physical_device_properties(ctx.physical_device())
        };
        let anisotropy = false;
        let mut samplers = Vec::with_capacity(SAMPLER_COUNT);
        for i in 0..SAMPLER_COUNT {
            let key = SamplerKey::from_index(i);
            let filter = if key.linear {
                vk::Filter::LINEAR
            } else {
                vk::Filter::NEAREST
            };
            let mode = |repeat: bool| {
                if repeat {
                    vk::SamplerAddressMode::REPEAT
                } else {
                    vk::SamplerAddressMode::CLAMP_TO_EDGE
                }
            };
            let info = vk::SamplerCreateInfo::default()
                .mag_filter(filter)
                .min_filter(filter)
                .mipmap_mode(if key.linear {
                    vk::SamplerMipmapMode::LINEAR
                } else {
                    vk::SamplerMipmapMode::NEAREST
                })
                .address_mode_u(mode(key.repeat_u))
                .address_mode_v(mode(key.repeat_v))
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .anisotropy_enable(anisotropy)
                .min_lod(0.0)
                .max_lod(if key.mipmap { vk::LOD_CLAMP_NONE } else { 0.0 });
            // SAFETY: valid create info on a live device.
            samplers.push(unsafe { device.create_sampler(&info, None) }?);
        }

        let static_sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLER,
            descriptor_count: SAMPLER_COUNT as u32,
        }];
        let static_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(SAMPLER_COUNT as u32)
            .pool_sizes(&static_sizes);
        // SAFETY: valid create info on a live device.
        let static_pool = unsafe { device.create_descriptor_pool(&static_info, None) }?;
        let layouts = vec![sampler_set_layout; SAMPLER_COUNT];
        let alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(static_pool)
            .set_layouts(&layouts);
        // SAFETY: the pool has room for exactly these sets.
        let sampler_sets = unsafe { device.allocate_descriptor_sets(&alloc) }?;
        for (set, sampler) in sampler_sets.iter().zip(&samplers) {
            let info = [vk::DescriptorImageInfo::default().sampler(*sampler)];
            let write = vk::WriteDescriptorSet::default()
                .dst_set(*set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&info);
            // SAFETY: the set and sampler are alive and not in use.
            unsafe { device.update_descriptor_sets(&[write], &[]) };
        }

        let mut gpu = Gpu {
            ctx: ctx.clone(),
            device,
            frame_set_layout,
            texture_set_layout,
            sampler_set_layout,
            prim_layout,
            prim_vert,
            rect_frag,
            image_frag,
            blur_down_frag,
            blur_up_frag,
            quad_vert,
            pipelines: HashMap::new(),
            node_layouts: HashMap::new(),
            node_pipelines: HashMap::new(),
            samplers,
            sampler_sets,
            static_pool,
            texture_pools: Vec::new(),
            texture_pool_size: max_textures.max(64) + 256,
            min_uniform_alignment: properties
                .limits
                .min_uniform_buffer_offset_alignment
                .max(16),
            max_image_dimension: properties.limits.max_image_dimension2_d,
        };
        gpu.add_texture_pool()?;
        Ok(gpu)
    }

    fn add_texture_pool(&mut self) -> Result<(), Error> {
        let sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: self.texture_pool_size,
        }];
        let info = vk::DescriptorPoolCreateInfo::default()
            .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
            .max_sets(self.texture_pool_size)
            .pool_sizes(&sizes);
        // SAFETY: valid create info on a live device.
        let pool = unsafe { self.device.create_descriptor_pool(&info, None) }?;
        self.texture_pools.push(pool);
        Ok(())
    }

    /// A descriptor set naming `view` (in `layout`) for set 1 or 3.
    pub fn texture_set(
        &mut self,
        view: vk::ImageView,
        layout: vk::ImageLayout,
    ) -> Result<TextureSet, Error> {
        let layouts = [self.texture_set_layout];
        let mut result = None;
        for (index, pool) in self.texture_pools.iter().enumerate().rev() {
            let alloc = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(*pool)
                .set_layouts(&layouts);
            // SAFETY: the pool and layout are alive; failure is reported.
            match unsafe { self.device.allocate_descriptor_sets(&alloc) } {
                Ok(sets) => {
                    result = Some(TextureSet {
                        set: sets[0],
                        pool: index,
                    });
                    break;
                }
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let set = match result {
            Some(set) => set,
            None => {
                self.add_texture_pool()?;
                let pool = self.texture_pools.len() - 1;
                let alloc = vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.texture_pools[pool])
                    .set_layouts(&layouts);
                // SAFETY: a fresh pool with room for the set.
                let sets = unsafe { self.device.allocate_descriptor_sets(&alloc) }?;
                TextureSet { set: sets[0], pool }
            }
        };
        let info = [vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(layout)];
        let write = vk::WriteDescriptorSet::default()
            .dst_set(set.set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&info);
        // SAFETY: the set was just allocated and is not in use.
        unsafe { self.device.update_descriptor_sets(&[write], &[]) };
        Ok(set)
    }

    /// Returns a texture set to its pool (the GPU must be done with it).
    pub fn free_texture_set(&self, set: TextureSet) {
        // SAFETY: the pool allows freeing and the caller guarantees that
        // no pending command buffer uses the set.
        let _ = unsafe {
            self.device
                .free_descriptor_sets(self.texture_pools[set.pool], &[set.set])
        };
    }

    pub fn sampler_set(&self, key: SamplerKey) -> vk::DescriptorSet {
        self.sampler_sets[key.index()]
    }

    pub fn sampler(&self, key: SamplerKey) -> vk::Sampler {
        self.samplers[key.index()]
    }

    /// The pipeline of `kind` for colour attachments of `format`.
    pub fn pipeline(
        &mut self,
        kind: PipelineKind,
        format: vk::Format,
    ) -> Result<vk::Pipeline, Error> {
        if let Some(p) = self.pipelines.get(&(kind, format)) {
            return Ok(*p);
        }
        let (fragment, blend) = match kind {
            PipelineKind::Rect => (self.rect_frag, true),
            PipelineKind::Image => (self.image_frag, true),
            PipelineKind::BlurDown => (self.blur_down_frag, false),
            PipelineKind::BlurUp => (self.blur_up_frag, false),
        };
        let pipeline =
            self.create_pipeline(self.prim_vert, fragment, self.prim_layout, format, blend)?;
        self.pipelines.insert((kind, format), pipeline);
        Ok(pipeline)
    }

    fn create_pipeline(
        &self,
        vertex: vk::ShaderModule,
        fragment: vk::ShaderModule,
        layout: vk::PipelineLayout,
        format: vk::Format,
        blend: bool,
    ) -> Result<vk::Pipeline, Error> {
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vertex)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fragment)
                .name(c"main"),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let attachments = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(blend)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let formats = [format];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering);
        // SAFETY: every referenced object is alive; dynamic rendering is a
        // Vulkan 1.3 core feature the context enables.
        let pipelines = unsafe {
            self.device
                .create_graphics_pipelines(self.ctx.pipeline_cache(), &[info], None)
        }
        .map_err(|(_, e)| Error::from(e))?;
        Ok(pipelines[0])
    }

    /// The layout of a shader-node module (created on first use).
    pub fn node_layout(&mut self, module: &'static ShaderModule) -> Result<&NodeLayout, Error> {
        let key = module_key(module);
        if !self.node_layouts.contains_key(&key) {
            let layout = self.create_node_layout(module)?;
            self.node_layouts.insert(key, layout);
        }
        Ok(&self.node_layouts[&key])
    }

    fn create_node_layout(&self, module: &'static ShaderModule) -> Result<NodeLayout, Error> {
        let block_size = module.block(0).map_or(0, |b| b.size);
        // The vertex stage reads qt_Matrix and qt_Opacity (80 bytes, std140).
        let uniform_size = block_size.max(80);
        let mut bindings = vec![
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT),
        ];
        let mut node_bindings = Vec::new();
        for texture in module.textures {
            if texture.set != 0 {
                return Err(Error::Unsupported(format!(
                    "shader {}: texture {} is in set {}",
                    module.name, texture.name, texture.set
                )));
            }
            if texture.texture_binding == texture.sampler_binding {
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(texture.texture_binding)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                );
            } else {
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(texture.texture_binding)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                );
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(texture.sampler_binding)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                );
            }
            node_bindings.push(NodeBinding {
                texture_binding: texture.texture_binding,
                sampler_binding: texture.sampler_binding,
            });
        }
        let set_layout = set_layout(&self.device, &bindings)?;
        let layouts = [set_layout];
        let info = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts);
        // SAFETY: the set layout was just created on this device.
        let layout = unsafe { self.device.create_pipeline_layout(&info, None) }?;
        let fragment = shader_module(&self.device, module)?;
        Ok(NodeLayout {
            set_layout,
            layout,
            fragment,
            uniform_size,
            bindings: node_bindings,
        })
    }

    /// The pipeline of a shader-node module for `format`.
    pub fn node_pipeline(
        &mut self,
        module: &'static ShaderModule,
        format: vk::Format,
        blending: bool,
    ) -> Result<vk::Pipeline, Error> {
        let key = (module_key(module), format, blending);
        if let Some(p) = self.node_pipelines.get(&key) {
            return Ok(*p);
        }
        let (layout, fragment) = {
            let l = self.node_layout(module)?;
            (l.layout, l.fragment)
        };
        let pipeline = self.create_pipeline(self.quad_vert, fragment, layout, format, blending)?;
        self.node_pipelines.insert(key, pipeline);
        Ok(pipeline)
    }
}

/// Shader modules are statics: their address identifies them.
pub(crate) fn module_key(module: &'static ShaderModule) -> usize {
    std::ptr::from_ref(module) as usize
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let d = &self.device;
        // SAFETY: the renderer waited for the device to be idle before its
        // fields drop; every handle below was created on this device and is
        // destroyed exactly once.
        unsafe {
            for p in self.pipelines.values().chain(self.node_pipelines.values()) {
                d.destroy_pipeline(*p, None);
            }
            for l in self.node_layouts.values() {
                d.destroy_pipeline_layout(l.layout, None);
                d.destroy_descriptor_set_layout(l.set_layout, None);
                d.destroy_shader_module(l.fragment, None);
            }
            for m in [
                self.prim_vert,
                self.rect_frag,
                self.image_frag,
                self.blur_down_frag,
                self.blur_up_frag,
                self.quad_vert,
            ] {
                d.destroy_shader_module(m, None);
            }
            for s in &self.samplers {
                d.destroy_sampler(*s, None);
            }
            d.destroy_descriptor_pool(self.static_pool, None);
            for p in &self.texture_pools {
                d.destroy_descriptor_pool(*p, None);
            }
            d.destroy_pipeline_layout(self.prim_layout, None);
            d.destroy_descriptor_set_layout(self.frame_set_layout, None);
            d.destroy_descriptor_set_layout(self.texture_set_layout, None);
            d.destroy_descriptor_set_layout(self.sampler_set_layout, None);
        }
    }
}
