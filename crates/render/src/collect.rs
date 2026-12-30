//! HyperTK, no upstream counterpart: the scene walk of one frame. It turns
//! the visible nodes into primitives (`Prim`) grouped into passes: pass 0
//! is the target, every `Layer` gets an offscreen pass composited into its
//! parent. Consecutive primitives with the same pipeline, textures,
//! sampler and scissor merge into one instanced draw.

use hypertk_core::geom::{CornerRadii, IRect, Point, Rect};
use hypertk_scene::{
    Effect, Fill, FillMode, ImageNode, LayerNode, NodeId, NodeKind, RectNode, ShaderNode, TextNode,
    Visitor, WalkControl, WalkState, WorldClip,
};
use hypertk_shaders::{ShaderModule, UniformWriter};
use hypertk_text::{FontDb, GlyphFormat, GlyphKey, Rasterizer};

use crate::atlas::{Atlas, GlyphSlot, MAX_PAGES_PER_FORMAT, PADDING, Page, Skyline};
use crate::gpu::{Gpu, PipelineKind, SamplerKey};
use crate::prim::{
    Affine, GpuStop, Prim, SdfClip, clamp_radii, image_flags, intersect, is_empty, pixels_to_ndc,
    premul, radii_array, rect_kind, round_out,
};
use crate::textures::Registry;

/// A texture a draw samples.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum TexRef {
    /// The 1×1 white texture (no texture, or no mask).
    White,
    /// A registry texture.
    Texture(u64),
    /// Image `image` of layer pass `pass` (0: its content, then shadows).
    Layer { pass: usize, image: usize },
}

/// One recorded command of a pass.
#[derive(Clone, Debug)]
pub(crate) enum Cmd {
    /// Instanced primitives `first..first + count`.
    Prims {
        kind: PipelineKind,
        texture: TexRef,
        mask: TexRef,
        sampler: SamplerKey,
        scissor: IRect,
        first: u32,
        count: u32,
    },
    /// A shader node ([`Frame::nodes`]).
    Node { index: usize, scissor: IRect },
}

/// GPU work on a layer's images after its content is drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PassEffect {
    /// Blurs image 0 in place.
    Blur { blur: BlurChain },
    /// Blurs image 0 into image `image` (a shadow source).
    Shadow { blur: BlurChain, image: usize },
}

/// The levels of one dual Kawase blur and its primitives: `levels` down
/// passes from `first`, then `levels` up passes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlurChain {
    pub levels: u32,
    pub first: u32,
}

/// One render pass of the frame.
pub(crate) struct Pass {
    /// The area in target pixels (pass 0: the whole target).
    pub area: IRect,
    /// Root logical coordinates to this pass's pixels.
    pub to_pixels: Affine,
    pub cmds: Vec<Cmd>,
    /// Layer passes composited by this pass, in paint order.
    pub children: Vec<usize>,
    pub effects: Vec<PassEffect>,
    /// Images of a layer pass: its content plus one per drop shadow.
    pub image_count: usize,
}

/// A shader node to draw.
pub(crate) struct NodeDraw {
    pub module: &'static ShaderModule,
    pub uniforms: Vec<u8>,
    pub textures: Vec<(u32, u64)>,
    pub blending: bool,
}

/// Everything the walk produced.
pub(crate) struct Frame {
    pub passes: Vec<Pass>,
    pub prims: Vec<Prim>,
    pub stops: Vec<GpuStop>,
    pub nodes: Vec<NodeDraw>,
}

/// The collecting visitor.
pub(crate) struct Collector<'a> {
    pub gpu: &'a mut Gpu,
    pub registry: &'a mut Registry,
    pub atlas: &'a mut Atlas,
    pub rasterizer: &'a mut Rasterizer,
    pub fonts: &'a FontDb,
    pub serial: u64,
    pub scale: f32,
    /// Damage bounding box in target pixels.
    pub damage: IRect,
    /// Damage bounding box in root logical coordinates (culling).
    pub damage_logical: Rect,
    pub frame: Frame,
    /// Open layers: node, pass, and the state the layer was entered with.
    stack: Vec<(NodeId, usize, WalkState)>,
}

impl<'a> Collector<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gpu: &'a mut Gpu,
        registry: &'a mut Registry,
        atlas: &'a mut Atlas,
        rasterizer: &'a mut Rasterizer,
        fonts: &'a FontDb,
        serial: u64,
        scale: f32,
        target: (u32, u32),
        damage: IRect,
    ) -> Collector<'a> {
        let main = Pass {
            area: IRect::new(0, 0, target.0 as i32, target.1 as i32),
            to_pixels: Affine::scale(scale, scale),
            cmds: Vec::new(),
            children: Vec::new(),
            effects: Vec::new(),
            image_count: 0,
        };
        let damage_logical = Rect::new(
            damage.x as f32 / scale,
            damage.y as f32 / scale,
            damage.width as f32 / scale,
            damage.height as f32 / scale,
        );
        Collector {
            gpu,
            registry,
            atlas,
            rasterizer,
            fonts,
            serial,
            scale,
            damage,
            damage_logical,
            frame: Frame {
                passes: vec![main],
                prims: Vec::new(),
                stops: Vec::new(),
                nodes: Vec::new(),
            },
            stack: Vec::new(),
        }
    }

    fn current_pass(&self) -> usize {
        self.stack.last().map_or(0, |(_, p, _)| *p)
    }

    /// The scissor (pass pixels) and the innermost SDF clip for a draw in
    /// `pass` under `clips`.
    fn clip_for(&self, pass: usize, clips: &[WorldClip]) -> (IRect, Option<SdfClip>) {
        let p = &self.frame.passes[pass];
        let mut scissor = IRect::new(0, 0, p.area.width, p.area.height);
        if pass == 0 {
            scissor = intersect(scissor, self.damage);
        }
        let mut sdf = None;
        for clip in clips {
            scissor = intersect(scissor, round_out(p.to_pixels.map_rect(clip.bounds)));
            let to_pixels = Affine::from_transform(clip.transform).then(p.to_pixels);
            let rounded = !clip.radii.is_zero();
            if (rounded || !to_pixels.is_axis_aligned())
                && let Some(inverse) = to_pixels.inverse()
            {
                sdf = Some(SdfClip {
                    rect: clip.rect,
                    radii: clamp_radii(clip.radii, clip.rect.width, clip.rect.height),
                    inverse,
                });
            }
        }
        (scissor, sdf)
    }

    /// Local coordinates to the pixels of `pass`.
    fn local_to_pixels(&self, pass: usize, state: &WalkState) -> Affine {
        Affine::from_transform(state.transform).then(self.frame.passes[pass].to_pixels)
    }

    fn ndc(&self, pass: usize) -> Affine {
        let a = self.frame.passes[pass].area;
        pixels_to_ndc(a.width.max(1) as u32, a.height.max(1) as u32)
    }

    /// Appends a primitive and merges it into the previous draw when it
    /// can.
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        pass: usize,
        kind: PipelineKind,
        texture: TexRef,
        mask: TexRef,
        sampler: SamplerKey,
        scissor: IRect,
        prim: Prim,
    ) {
        if is_empty(scissor) {
            return;
        }
        let index = self.frame.prims.len() as u32;
        self.frame.prims.push(prim);
        let cmds = &mut self.frame.passes[pass].cmds;
        if let Some(Cmd::Prims {
            kind: k,
            texture: t,
            mask: m,
            sampler: s,
            scissor: sc,
            first,
            count,
        }) = cmds.last_mut()
            && *k == kind
            && *t == texture
            && *m == mask
            && *s == sampler
            && *sc == scissor
            && *first + *count == index
        {
            *count += 1;
            return;
        }
        cmds.push(Cmd::Prims {
            kind,
            texture,
            mask,
            sampler,
            scissor,
            first: index,
            count: 1,
        });
    }

    fn use_texture(&mut self, id: u64) -> bool {
        match self.registry.entries.get_mut(&id) {
            Some(entry) => {
                entry.last_used = self.serial;
                true
            }
            None => false,
        }
    }

    fn rect(&mut self, node: &RectNode, state: &WalkState) {
        let r = node.rect;
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        let pass = self.current_pass();
        let m = self.local_to_pixels(pass, state);
        let ndc = m.then(self.ndc(pass));
        let (scissor, clip) = self.clip_for(pass, &state.clips);
        let opacity = state.opacity;
        let margin = 1.0 / m.mean_scale().max(1e-6);
        let (kind, color0) = match &node.fill {
            Fill::Solid(c) => (rect_kind::SOLID, premul(*c, opacity)),
            Fill::Linear(_) => (rect_kind::LINEAR, [0.0; 4]),
            Fill::Radial(_) => (rect_kind::RADIAL, [0.0; 4]),
        };
        let mut prim = Prim::new(ndc, r, margin, kind).with_clip(clip.as_ref());
        prim.radii = radii_array(clamp_radii(node.radii, r.width, r.height));
        prim.color0 = color0;
        let (first, count, grad) = match &node.fill {
            Fill::Solid(_) => (0, 0, [0.0; 4]),
            Fill::Linear(g) => {
                let (first, count) = self.stops(&g.stops, opacity);
                (first, count, [g.start.x, g.start.y, g.end.x, g.end.y])
            }
            Fill::Radial(g) => {
                let (first, count) = self.stops(&g.stops, opacity);
                (first, count, [g.center.x, g.center.y, g.radius, 0.0])
            }
        };
        let border_width = node.border.map_or(0.0, |b| b.width.max(0.0));
        if let Some(b) = node.border {
            prim.color1 = premul(b.color, opacity);
        }
        prim.params = [
            border_width,
            if node.antialiasing { 1.0 } else { 0.0 },
            first as f32,
            count as f32,
        ];
        prim.grad = grad;
        if count == 0 && kind != rect_kind::SOLID {
            // A gradient without stops draws nothing.
            return;
        }
        self.push(
            pass,
            PipelineKind::Rect,
            TexRef::White,
            TexRef::White,
            SamplerKey::default(),
            scissor,
            prim,
        );
    }

    fn stops(&mut self, stops: &[hypertk_scene::GradientStop], opacity: f32) -> (u32, u32) {
        let first = self.frame.stops.len() as u32;
        for s in stops {
            self.frame.stops.push(GpuStop {
                color: premul(s.color, opacity),
                offset: [s.offset, 0.0, 0.0, 0.0],
            });
        }
        (first, stops.len() as u32)
    }

    fn image(&mut self, node: &ImageNode, state: &WalkState) {
        let id = node.texture.0;
        if !self.use_texture(id) {
            return;
        }
        let (coverage, mip_levels) = {
            let e = &self.registry.entries[&id];
            (e.coverage, e.mip_levels)
        };
        let (tw, th) = (node.texture_size.0 as f32, node.texture_size.1 as f32);
        if tw <= 0.0 || th <= 0.0 || node.rect.width <= 0.0 || node.rect.height <= 0.0 {
            return;
        }
        let pass = self.current_pass();
        let m = self.local_to_pixels(pass, state);
        let ndc = m.then(self.ndc(pass));
        let (scissor, clip) = self.clip_for(pass, &state.clips);
        let Some(quad) = image_quad(node, tw, th) else {
            return;
        };
        let sampler = SamplerKey {
            linear: node.smooth,
            repeat_u: quad.repeat_u,
            repeat_v: quad.repeat_v,
            mipmap: node.mipmap && mip_levels > 1,
        };
        let mut prim =
            Prim::new(ndc, quad.rect, 0.0, flags_f32(coverage, 0)).with_clip(clip.as_ref());
        prim.uv = quad.uv;
        prim.color0 = premul(node.tint, state.opacity);
        self.push(
            pass,
            PipelineKind::Image,
            TexRef::Texture(id),
            TexRef::White,
            sampler,
            scissor,
            prim,
        );
    }

    fn text(&mut self, node: &TextNode, state: &WalkState) {
        let pass = self.current_pass();
        let m = self.local_to_pixels(pass, state);
        let to_ndc = self.ndc(pass);
        let (scissor, clip) = self.clip_for(pass, &state.clips);
        let opacity = state.opacity;
        let pixel_aligned = m.is_axis_aligned() && (m.a - m.d).abs() < 1e-4;
        let glyph_scale = if pixel_aligned { m.a } else { m.mean_scale() };
        if glyph_scale <= 0.0 {
            return;
        }
        let atlas_size = self.atlas.size as f32;
        for run in node.runs.iter() {
            let mut font = run.font.clone();
            font.size *= glyph_scale;
            for g in &run.glyphs {
                let pen = Point::new(
                    node.origin.x + run.origin.x + g.x,
                    node.origin.y + run.origin.y + g.y,
                );
                let (key, quad, local) = if pixel_aligned {
                    let px = m.map(pen);
                    let (key, ix) = GlyphKey::new(&font, g.id, px.x);
                    (key, (ix as f32, px.y.round()), false)
                } else {
                    let (key, _) = GlyphKey::new(&font, g.id, 0.0);
                    (key, (pen.x, pen.y), true)
                };
                let Some((slot, format)) = self.glyph(&key, &run.font.variations) else {
                    continue;
                };
                let page = &self.atlas.pages[slot.page];
                let texture = page.texture;
                let rect = if local {
                    let s = glyph_scale;
                    Rect::new(
                        quad.0 + slot.left as f32 / s,
                        quad.1 + slot.top as f32 / s,
                        slot.width as f32 / s,
                        slot.height as f32 / s,
                    )
                } else {
                    Rect::new(
                        quad.0 + slot.left as f32,
                        quad.1 + slot.top as f32,
                        slot.width as f32,
                        slot.height as f32,
                    )
                };
                let xform = if local { m.then(to_ndc) } else { to_ndc };
                let (flags, color0) = match format {
                    GlyphFormat::Alpha8 => (image_flags::COVERAGE, premul(node.color, opacity)),
                    GlyphFormat::Rgba8Premultiplied => {
                        let a = node.color.a * opacity;
                        (0, [a, a, a, a])
                    }
                };
                let mut prim = Prim::new(xform, rect, 0.0, flags as f32).with_clip(clip.as_ref());
                prim.uv = [
                    slot.x as f32 / atlas_size,
                    slot.y as f32 / atlas_size,
                    (slot.x + slot.width) as f32 / atlas_size,
                    (slot.y + slot.height) as f32 / atlas_size,
                ];
                prim.color0 = color0;
                if let Some(entry) = self.registry.entries.get_mut(&texture) {
                    entry.last_used = self.serial;
                }
                self.push(
                    pass,
                    PipelineKind::Image,
                    TexRef::Texture(texture),
                    TexRef::White,
                    SamplerKey::LINEAR_CLAMP,
                    scissor,
                    prim,
                );
            }
        }
        // Decorations after the glyphs, as solid rectangles.
        let ndc = m.then(to_ndc);
        let margin = 1.0 / m.mean_scale().max(1e-6);
        for d in &node.decorations {
            let r = d.translate(node.origin.x, node.origin.y);
            if r.width <= 0.0 || r.height <= 0.0 {
                continue;
            }
            let mut prim = Prim::new(ndc, r, margin, rect_kind::SOLID).with_clip(clip.as_ref());
            prim.color0 = premul(node.color, opacity);
            prim.params = [0.0, 1.0, 0.0, 0.0];
            self.push(
                pass,
                PipelineKind::Rect,
                TexRef::White,
                TexRef::White,
                SamplerKey::default(),
                scissor,
                prim,
            );
        }
    }

    /// The atlas slot of a glyph, rasterised and queued for upload when
    /// missing. `None` for glyphs without an image.
    fn glyph(
        &mut self,
        key: &GlyphKey,
        variations: &[hypertk_text::Variation],
    ) -> Option<(GlyphSlot, GlyphFormat)> {
        if let Some(slot) = self.atlas.glyphs.get(key) {
            let slot = (*slot)?;
            let page = &mut self.atlas.pages[slot.page];
            page.last_used = self.serial;
            return Some((slot, page.format));
        }
        let Some(image) = self.rasterizer.rasterize(self.fonts, key, variations) else {
            self.atlas.glyphs.insert(*key, None);
            return None;
        };
        if image.width == 0 || image.height == 0 {
            self.atlas.glyphs.insert(*key, None);
            return None;
        }
        let format = image.format;
        let (w, h) = (image.width, image.height);
        if w + PADDING > self.atlas.size || h + PADDING > self.atlas.size {
            log::warn!("glyph {w}×{h} does not fit the {} atlas", self.atlas.size);
            self.atlas.glyphs.insert(*key, None);
            return None;
        }
        let (page, x, y) = match self.atlas.allocate(format, w, h) {
            Some(found) => found,
            None => {
                let page = match self.atlas.eviction_candidate(format, self.serial) {
                    Some(page) if self.atlas.page_count(format) >= MAX_PAGES_PER_FORMAT => {
                        self.atlas.evict(page);
                        page
                    }
                    _ => match self.new_page(format) {
                        Ok(page) => page,
                        Err(e) => {
                            log::warn!("cannot create a glyph atlas page: {e}");
                            return None;
                        }
                    },
                };
                let (x, y) = self.atlas.pages[page]
                    .packer
                    .allocate(w + PADDING, h + PADDING)?;
                (page, x, y)
            }
        };
        // Upload the glyph with its zero padding on the right and bottom,
        // so that a recycled page never leaks an old glyph into filtering.
        let bpp = match format {
            GlyphFormat::Alpha8 => 1,
            GlyphFormat::Rgba8Premultiplied => 4,
        };
        let pw = (w + PADDING) as usize;
        let ph = (h + PADDING) as usize;
        let mut pixels = vec![0u8; pw * ph * bpp];
        let row = w as usize * bpp;
        for r in 0..h as usize {
            let src = &image.data[r * row..(r + 1) * row];
            pixels[r * pw * bpp..r * pw * bpp + row].copy_from_slice(src);
        }
        let texture = self.atlas.pages[page].texture;
        self.registry.queue_upload(
            texture,
            IRect::new(x as i32, y as i32, pw as i32, ph as i32),
            &pixels,
            false,
        );
        self.atlas.pages[page].last_used = self.serial;
        let slot = GlyphSlot {
            page,
            x,
            y,
            width: w,
            height: h,
            left: image.left,
            top: image.top,
        };
        self.atlas.glyphs.insert(*key, Some(slot));
        Some((slot, format))
    }

    fn new_page(&mut self, format: GlyphFormat) -> Result<usize, crate::Error> {
        let size = self.atlas.size;
        let (vk_format, bpp) = match format {
            GlyphFormat::Alpha8 => (hyperwm_vulkan::vk::Format::R8_UNORM, 1),
            GlyphFormat::Rgba8Premultiplied => (hyperwm_vulkan::vk::Format::R8G8B8A8_UNORM, 4),
        };
        let texture = self.registry.create(self.gpu, size, size, vk_format, 1)?;
        let zeros = vec![0u8; (size * size) as usize * bpp];
        self.registry.queue_upload(
            texture,
            IRect::new(0, 0, size as i32, size as i32),
            &zeros,
            false,
        );
        self.atlas.pages.push(Page {
            format,
            texture,
            packer: Skyline::new(size, size),
            last_used: self.serial,
        });
        Ok(self.atlas.pages.len() - 1)
    }

    fn shader(&mut self, node: &ShaderNode, state: &WalkState) {
        let r = node.rect;
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        let pass = self.current_pass();
        let (scissor, clip) = self.clip_for(pass, &state.clips);
        if is_empty(scissor) {
            return;
        }
        match clip {
            Some(clip) => self.shader_through_layer(node, state, pass, scissor, clip),
            None => self.shader_into(node, state, pass, scissor),
        }
    }

    /// A shader node under a rounded or rotated clip: a shader evaluates no clip of its own, so it is drawn into an
    /// offscreen pass over its visible bounds and that pass is composited with the clip (as a `Layer` is).
    fn shader_through_layer(
        &mut self,
        node: &ShaderNode,
        state: &WalkState,
        parent: usize,
        scissor: IRect,
        clip: SdfClip,
    ) {
        let parent_area = self.frame.passes[parent].area;
        let world = Affine::from_transform(state.transform)
            .then(Affine::scale(self.scale, self.scale))
            .map_rect(node.rect);
        let visible = IRect::new(
            scissor.x + parent_area.x,
            scissor.y + parent_area.y,
            scissor.width,
            scissor.height,
        );
        let mut area = intersect(round_out(world), visible);
        let max = self.gpu.max_image_dimension.min(8192) as i32;
        area.width = area.width.min(max);
        area.height = area.height.min(max);
        if is_empty(area) {
            return;
        }
        let layer = self.frame.passes.len();
        self.frame.passes.push(Pass {
            area,
            to_pixels: Affine::scale(self.scale, self.scale)
                .then(Affine::translate(-area.x as f32, -area.y as f32)),
            cmds: Vec::new(),
            children: Vec::new(),
            effects: Vec::new(),
            image_count: 1,
        });
        self.shader_into(
            node,
            state,
            layer,
            IRect::new(0, 0, area.width, area.height),
        );
        self.frame.passes[parent].children.push(layer);
        let quad = Rect::new(
            (area.x - parent_area.x) as f32,
            (area.y - parent_area.y) as f32,
            area.width as f32,
            area.height as f32,
        );
        // The shader applied qt_Opacity already.
        let mut prim = Prim::new(self.ndc(parent), quad, 0.0, image_flags::LAYER as f32)
            .with_clip(Some(&clip));
        prim.color0 = [1.0; 4];
        prim.params = layer_params(area);
        self.push(
            parent,
            PipelineKind::Image,
            TexRef::Layer {
                pass: layer,
                image: 0,
            },
            TexRef::White,
            SamplerKey::LINEAR_CLAMP,
            scissor,
            prim,
        );
    }

    /// Draws a shader node into `pass` within `scissor` (its pixels).
    fn shader_into(&mut self, node: &ShaderNode, state: &WalkState, pass: usize, scissor: IRect) {
        let r = node.rect;
        let ndc = self.local_to_pixels(pass, state).then(self.ndc(pass));
        // qt_Matrix maps qt_TexCoord0's unit square onto the node's
        // rectangle in clip space.
        let matrix = [
            [ndc.a * r.width, ndc.b * r.width, 0.0, 0.0],
            [ndc.c * r.height, ndc.d * r.height, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [
                ndc.a * r.x + ndc.c * r.y + ndc.e,
                ndc.b * r.x + ndc.d * r.y + ndc.f,
                0.0,
                1.0,
            ],
        ];
        let block_size = node.shader.block(0).map_or(0, |b| b.size as usize);
        let mut uniforms = node.uniforms.clone();
        uniforms.resize(block_size.max(80), 0);
        let written = match node.shader.block(0) {
            Some(block) => {
                let mut w = UniformWriter::new(block, &mut uniforms);
                w.set_mat4("qt_Matrix", matrix) & w.set_f32("qt_Opacity", state.opacity)
            }
            None => false,
        };
        if !written {
            // Without the contract's members, write them where the vertex
            // stage reads them (offsets 0 and 64).
            for (i, v) in matrix.as_flattened().iter().enumerate() {
                uniforms[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
            }
            uniforms[64..68].copy_from_slice(&state.opacity.to_ne_bytes());
        }
        let mut textures = Vec::new();
        for (binding, id) in &node.textures {
            if self.use_texture(id.0) {
                textures.push((*binding, id.0));
            }
        }
        let index = self.frame.nodes.len();
        self.frame.nodes.push(NodeDraw {
            module: node.shader,
            uniforms,
            textures,
            blending: node.blending,
        });
        self.frame.passes[pass]
            .cmds
            .push(Cmd::Node { index, scissor });
    }

    fn enter_layer(&mut self, id: NodeId, layer: &LayerNode, state: &WalkState) -> WalkControl {
        let parent = self.current_pass();
        let reach = effect_reach(layer) * self.scale;
        let parent_area = self.frame.passes[parent].area;
        let limit = IRect::new(
            parent_area.x - reach.ceil() as i32,
            parent_area.y - reach.ceil() as i32,
            parent_area.width + 2 * reach.ceil() as i32,
            parent_area.height + 2 * reach.ceil() as i32,
        );
        let mut area = intersect(
            round_out(Affine::scale(self.scale, self.scale).map_rect(state.bounds)),
            limit,
        );
        let max = self.gpu.max_image_dimension.min(8192) as i32;
        area.width = area.width.min(max);
        area.height = area.height.min(max);
        if is_empty(area) {
            return WalkControl::SkipChildren;
        }
        let pass = self.frame.passes.len();
        self.frame.passes.push(Pass {
            area,
            to_pixels: Affine::scale(self.scale, self.scale)
                .then(Affine::translate(-area.x as f32, -area.y as f32)),
            cmds: Vec::new(),
            children: Vec::new(),
            effects: Vec::new(),
            image_count: 1,
        });
        self.stack.push((id, pass, state.clone()));
        WalkControl::Continue
    }

    fn leave_layer(&mut self, layer: &LayerNode, pass: usize, enter: &WalkState) {
        let parent = self.current_pass();
        self.frame.passes[parent].children.push(pass);
        let area = self.frame.passes[pass].area;
        let parent_area = self.frame.passes[parent].area;
        let opacity = layer.opacity * enter.opacity;
        let (scissor, clip) = self.clip_for(parent, &enter.clips);
        let to_ndc = self.ndc(parent);
        let quad = Rect::new(
            (area.x - parent_area.x) as f32,
            (area.y - parent_area.y) as f32,
            area.width as f32,
            area.height as f32,
        );
        let local = Affine::from_transform(enter.transform);
        let mut flags = 0;
        let mut color0 = [opacity; 4];
        let mut mask = TexRef::White;
        for effect in &layer.effects {
            match effect {
                Effect::Blur { radius } => {
                    let radius = radius * self.scale;
                    if radius >= 0.5 {
                        let blur = self.blur_chain(area, radius);
                        self.frame.passes[pass]
                            .effects
                            .push(PassEffect::Blur { blur });
                    }
                }
                Effect::DropShadow {
                    offset,
                    blur,
                    spread: _,
                    color,
                } => {
                    let image = self.frame.passes[pass].image_count;
                    self.frame.passes[pass].image_count += 1;
                    let chain = self.blur_chain(area, (blur * self.scale).max(1.0));
                    self.frame.passes[pass]
                        .effects
                        .push(PassEffect::Shadow { blur: chain, image });
                    let d = linear_map(local, *offset);
                    let shadow_quad = quad.translate(d.x * self.scale, d.y * self.scale);
                    let mut prim = Prim::new(
                        to_ndc,
                        shadow_quad,
                        0.0,
                        (image_flags::COLORIZE | image_flags::LAYER) as f32,
                    )
                    .with_clip(clip.as_ref());
                    prim.color0 = premul(*color, opacity);
                    prim.params = layer_params(area);
                    self.push(
                        parent,
                        PipelineKind::Image,
                        TexRef::Layer { pass, image },
                        TexRef::White,
                        SamplerKey::LINEAR_CLAMP,
                        scissor,
                        prim,
                    );
                }
                Effect::RectangularShadow {
                    rect,
                    radii,
                    offset,
                    blur,
                    spread,
                    color,
                } => {
                    let shape = rect.inflate(*spread, *spread).translate(offset.x, offset.y);
                    if shape.width <= 0.0 || shape.height <= 0.0 {
                        continue;
                    }
                    let m = local.then(self.frame.passes[parent].to_pixels);
                    let ndc = m.then(to_ndc);
                    // Three standard deviations within the reach the scene allows.
                    let sigma = blur.max(0.0) / 3.0;
                    let margin = 3.0 * sigma + 1.0 / m.mean_scale().max(1e-6);
                    let grown = CornerRadii {
                        top_left: radii.top_left + spread,
                        top_right: radii.top_right + spread,
                        bottom_right: radii.bottom_right + spread,
                        bottom_left: radii.bottom_left + spread,
                    };
                    let mut prim =
                        Prim::new(ndc, shape, margin, rect_kind::SHADOW).with_clip(clip.as_ref());
                    prim.radii = radii_array(clamp_radii(grown, shape.width, shape.height));
                    prim.color0 = premul(*color, opacity);
                    prim.params = [sigma, 1.0, 0.0, 0.0];
                    self.push(
                        parent,
                        PipelineKind::Rect,
                        TexRef::White,
                        TexRef::White,
                        SamplerKey::default(),
                        scissor,
                        prim,
                    );
                }
                Effect::Colorize { color } => {
                    flags |= image_flags::COLORIZE;
                    color0 = premul(*color, opacity);
                }
                Effect::Mask { texture } => {
                    if self.use_texture(texture.0) {
                        flags |= image_flags::MASK;
                        if self.registry.entries[&texture.0].coverage {
                            flags |= image_flags::MASK_COVERAGE;
                        }
                        mask = TexRef::Texture(texture.0);
                    }
                }
            }
        }
        let mut prim = Prim::new(to_ndc, quad, 0.0, (flags | image_flags::LAYER) as f32)
            .with_clip(clip.as_ref());
        prim.color0 = color0;
        prim.params = layer_params(area);
        self.push(
            parent,
            PipelineKind::Image,
            TexRef::Layer { pass, image: 0 },
            mask,
            SamplerKey::LINEAR_CLAMP,
            scissor,
            prim,
        );
    }

    /// The primitives of a dual Kawase blur of `radius` pixels over an
    /// image of `area`'s size.
    fn blur_chain(&mut self, area: IRect, radius: f32) -> BlurChain {
        let (levels, offset) = blur_levels(radius);
        let first = self.frame.prims.len() as u32;
        let sizes = level_sizes(area.width as u32, area.height as u32, levels);
        let full = Affine {
            a: 2.0,
            d: 2.0,
            e: -1.0,
            f: -1.0,
            ..Affine::IDENTITY
        };
        let unit = Rect::new(0.0, 0.0, 1.0, 1.0);
        // Down passes read level i - 1, up passes read level i.
        // `params.xy` is the source level's size in texels: pool images
        // may be larger, so the shaders map onto (and clamp to) that area.
        for i in 1..=levels as usize {
            let (sw, sh) = sizes[i - 1];
            let mut prim = Prim::new(full, unit, 0.0, 0.0);
            prim.params = [sw as f32, sh as f32, offset, 0.0];
            self.frame.prims.push(prim);
        }
        for i in (1..=levels as usize).rev() {
            let (sw, sh) = sizes[i];
            let mut prim = Prim::new(full, unit, 0.0, 0.0);
            prim.params = [sw as f32, sh as f32, offset, 0.0];
            self.frame.prims.push(prim);
        }
        BlurChain { levels, first }
    }
}

/// Levels and sample offset of a dual Kawase blur approximating a Gaussian
/// whose three standard deviations equal `radius` pixels (the reach the
/// scene grows a layer's bounds by).
///
/// The variance of the chain, per axis in full-resolution pixels, is the
/// sum over levels `i = 1..=L` of the down pass (four bilinear taps around
/// a texel corner and four diagonal ones at `offset / 2` texels:
/// `1/4 + offset²/8` texels² of level `i − 1`, `4^(i−1)` pixels² each) and
/// the up pass (taps at `offset` and `offset / 2` texels weighted 1 and 2:
/// `offset²/3` plus about 0.19 for the bilinear upsampling, in texels² of
/// level `i`, `4^i` pixels² each). The fewest levels whose offset stays at
/// most 1.5 are used (larger offsets leave gaps between the taps).
pub(crate) fn blur_levels(radius: f32) -> (u32, f32) {
    const MAX_OFFSET: f32 = 1.5;
    let target = (radius / 3.0).powi(2);
    let (mut constant, mut quadratic) = (0.0f32, 0.0f32);
    for level in 1..=6u32 {
        let below = 4f32.powi(level as i32 - 1);
        let at = 4f32.powi(level as i32);
        constant += 0.25 * below + 0.19 * at;
        quadratic += 0.125 * below + at / 3.0;
        let offset = ((target - constant) / quadratic).max(0.0).sqrt();
        if offset <= MAX_OFFSET || level == 6 {
            return (level, offset.clamp(0.25, MAX_OFFSET));
        }
    }
    (6, MAX_OFFSET)
}

/// `params` of a primitive compositing a layer pass of `area`: the size of
/// the pass in texels of its pool image (`image_flags::LAYER`).
fn layer_params(area: IRect) -> [f32; 4] {
    [area.width as f32, area.height as f32, 0.0, 0.0]
}

/// Sizes of blur levels 0..=levels.
pub(crate) fn level_sizes(width: u32, height: u32, levels: u32) -> Vec<(u32, u32)> {
    (0..=levels)
        .map(|i| {
            let d = 1u32 << i;
            (width.div_ceil(d).max(1), height.div_ceil(d).max(1))
        })
        .collect()
}

/// How far a layer's effects reach beyond its content, logical pixels.
fn effect_reach(layer: &LayerNode) -> f32 {
    let mut reach: f32 = 0.0;
    for e in &layer.effects {
        reach = reach.max(match e {
            Effect::Blur { radius } => radius * 2.0,
            Effect::DropShadow {
                offset,
                blur,
                spread,
                ..
            } => offset.x.abs().max(offset.y.abs()) + blur * 2.0 + spread,
            Effect::RectangularShadow {
                offset,
                blur,
                spread,
                ..
            } => offset.x.abs().max(offset.y.abs()) + blur * 2.0 + spread,
            Effect::Colorize { .. } | Effect::Mask { .. } => 0.0,
        });
    }
    reach
}

/// The linear part of `m` applied to a vector.
fn linear_map(m: Affine, v: Point) -> Point {
    Point::new(m.a * v.x + m.c * v.y, m.b * v.x + m.d * v.y)
}

fn flags_f32(coverage: bool, extra: u32) -> f32 {
    (if coverage { image_flags::COVERAGE } else { 0 } | extra) as f32
}

/// A resolved image quad: where it goes (local) and what it samples.
pub(crate) struct ImageQuad {
    pub rect: Rect,
    pub uv: [f32; 4],
    pub repeat_u: bool,
    pub repeat_v: bool,
}

/// Resolves an image node's fill mode into one quad (Qt's `Image`
/// alignment: centred).
pub(crate) fn image_quad(node: &ImageNode, tw: f32, th: f32) -> Option<ImageQuad> {
    let r = node.rect;
    let src = node.source_rect.unwrap_or(Rect::new(0.0, 0.0, tw, th));
    if src.width <= 0.0 || src.height <= 0.0 {
        return None;
    }
    let uv_of = |s: Rect| {
        [
            s.x / tw,
            s.y / th,
            (s.x + s.width) / tw,
            (s.y + s.height) / th,
        ]
    };
    let centred =
        |w: f32, h: f32| Rect::new(r.x + (r.width - w) * 0.5, r.y + (r.height - h) * 0.5, w, h);
    // Texture coordinates of a tiling axis: tiles of `tile` local units
    // (one texel each), centred on the rectangle.
    let tiled = |start: f32, len: f32, tile: f32, src_start: f32, tex: f32| {
        let origin = start + (len - tile) * 0.5;
        let u0 = (start - origin) / tile * (tile / tex) + src_start / tex;
        let u1 = (start + len - origin) / tile * (tile / tex) + src_start / tex;
        (u0, u1)
    };
    let quad = match node.fill_mode {
        FillMode::Stretch => ImageQuad {
            rect: r,
            uv: uv_of(src),
            repeat_u: false,
            repeat_v: false,
        },
        FillMode::PreserveAspectFit => {
            let s = (r.width / src.width).min(r.height / src.height);
            ImageQuad {
                rect: centred(src.width * s, src.height * s),
                uv: uv_of(src),
                repeat_u: false,
                repeat_v: false,
            }
        }
        FillMode::PreserveAspectCrop => {
            let s = (r.width / src.width).max(r.height / src.height);
            let (vw, vh) = (r.width / s, r.height / s);
            let visible = Rect::new(
                src.x + (src.width - vw) * 0.5,
                src.y + (src.height - vh) * 0.5,
                vw,
                vh,
            );
            ImageQuad {
                rect: r,
                uv: uv_of(visible),
                repeat_u: false,
                repeat_v: false,
            }
        }
        FillMode::Tile => {
            let (u0, u1) = tiled(r.x, r.width, tw, 0.0, tw);
            let (v0, v1) = tiled(r.y, r.height, th, 0.0, th);
            ImageQuad {
                rect: r,
                uv: [u0, v0, u1, v1],
                repeat_u: true,
                repeat_v: true,
            }
        }
        FillMode::TileVertically => {
            let (v0, v1) = tiled(r.y, r.height, th, 0.0, th);
            ImageQuad {
                rect: r,
                uv: [src.x / tw, v0, (src.x + src.width) / tw, v1],
                repeat_u: false,
                repeat_v: true,
            }
        }
        FillMode::TileHorizontally => {
            let (u0, u1) = tiled(r.x, r.width, tw, 0.0, tw);
            ImageQuad {
                rect: r,
                uv: [u0, src.y / th, u1, (src.y + src.height) / th],
                repeat_u: true,
                repeat_v: false,
            }
        }
        FillMode::Pad => {
            let natural = centred(src.width, src.height);
            let x0 = natural.x.max(r.x);
            let y0 = natural.y.max(r.y);
            let x1 = (natural.x + natural.width).min(r.x + r.width);
            let y1 = (natural.y + natural.height).min(r.y + r.height);
            if x1 <= x0 || y1 <= y0 {
                return None;
            }
            let visible = Rect::new(
                src.x + (x0 - natural.x),
                src.y + (y0 - natural.y),
                x1 - x0,
                y1 - y0,
            );
            ImageQuad {
                rect: Rect::new(x0, y0, x1 - x0, y1 - y0),
                uv: uv_of(visible),
                repeat_u: false,
                repeat_v: false,
            }
        }
    };
    Some(quad)
}

impl Visitor for Collector<'_> {
    fn enter(&mut self, id: NodeId, kind: &NodeKind, state: &WalkState) -> WalkControl {
        if self.stack.is_empty() && !crate::prim::rect_intersects(state.bounds, self.damage_logical)
        {
            return WalkControl::SkipChildren;
        }
        if state.opacity <= 0.0 {
            return WalkControl::SkipChildren;
        }
        match kind {
            NodeKind::Rect(node) => self.rect(node, state),
            NodeKind::Image(node) => self.image(node, state),
            NodeKind::Text(node) => self.text(node, state),
            NodeKind::Shader(node) => self.shader(node, state),
            NodeKind::Layer(layer) => return self.enter_layer(id, layer, state),
            NodeKind::Group | NodeKind::Clip(_) | NodeKind::Transform(_) | NodeKind::Opacity(_) => {
            }
        }
        WalkControl::Continue
    }

    fn leave(&mut self, id: NodeId, kind: &NodeKind, _state: &WalkState) {
        if let NodeKind::Layer(layer) = kind
            && self.stack.last().is_some_and(|(top, _, _)| *top == id)
        {
            let (_, pass, enter) = self.stack.pop().expect("open layer");
            self.leave_layer(layer, pass, &enter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertk_core::geom::Color;
    use hypertk_scene::TextureId;

    fn node(mode: FillMode, rect: Rect) -> ImageNode {
        ImageNode {
            rect,
            texture: TextureId(1),
            texture_size: (20, 10),
            source_rect: None,
            fill_mode: mode,
            smooth: true,
            mipmap: false,
            tint: Color::WHITE,
        }
    }

    #[test]
    fn fit_and_crop_keep_the_aspect() {
        let fit = image_quad(
            &node(FillMode::PreserveAspectFit, Rect::new(0.0, 0.0, 40.0, 40.0)),
            20.0,
            10.0,
        )
        .unwrap();
        assert_eq!(fit.rect, Rect::new(0.0, 10.0, 40.0, 20.0));
        let crop = image_quad(
            &node(
                FillMode::PreserveAspectCrop,
                Rect::new(0.0, 0.0, 40.0, 40.0),
            ),
            20.0,
            10.0,
        )
        .unwrap();
        assert_eq!(crop.rect, Rect::new(0.0, 0.0, 40.0, 40.0));
        assert_eq!(crop.uv, [0.25, 0.0, 0.75, 1.0]);
    }

    #[test]
    fn tiles_are_centred() {
        let tile = image_quad(
            &node(FillMode::Tile, Rect::new(0.0, 0.0, 60.0, 10.0)),
            20.0,
            10.0,
        )
        .unwrap();
        assert_eq!(tile.uv, [-1.0, 0.0, 2.0, 1.0]);
        assert!(tile.repeat_u && tile.repeat_v);
    }

    #[test]
    fn pad_is_clipped_to_the_rectangle() {
        let pad = image_quad(
            &node(FillMode::Pad, Rect::new(0.0, 0.0, 10.0, 10.0)),
            20.0,
            10.0,
        )
        .unwrap();
        assert_eq!(pad.rect, Rect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(pad.uv, [0.25, 0.0, 0.75, 1.0]);
    }

    #[test]
    fn blur_levels_grow_with_the_radius() {
        // Values from the variance formula worked by hand.
        let (levels, offset) = blur_levels(6.0);
        assert_eq!(levels, 1);
        assert!((offset - 1.43).abs() < 0.01, "{offset}");
        let (levels, offset) = blur_levels(8.0);
        assert_eq!(levels, 2);
        assert!((offset - 0.53).abs() < 0.01, "{offset}");
        assert_eq!(blur_levels(20.0).0, 3);
        assert!(blur_levels(64.0).0 > blur_levels(20.0).0);
        assert_eq!(level_sizes(9, 4, 2), vec![(9, 4), (5, 2), (3, 1)]);
    }
}
