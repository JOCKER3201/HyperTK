#version 450
// HyperTK, no upstream counterpart: textured primitives (images, glyphs
// from the atlases, offscreen layers when composited).
//
// Flags (xform1.w): 1 the texture is coverage in its red channel (R8 glyph
// atlas, alpha textures), 2 colorise (keep only the texel's alpha), 4
// multiply by the mask texture's alpha, 8 the mask is coverage in its red
// channel (an R8 texture), 16 the texture is a layer pass in a pool image
// that may be larger (params.xy: the pass's size in texels; see below).
// color0 multiplies the result.

layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in int v_index;
layout(location = 0) out vec4 frag_color;

layout(set = 1, binding = 0) uniform texture2D u_texture;
layout(set = 2, binding = 0) uniform sampler u_sampler;
layout(set = 3, binding = 0) uniform texture2D u_mask;

void main() {
    Prim p = prims[v_index];
    int flags = int(p.xform1.w);
    // A layer pass covers the top-left params.xy texels of its pool image:
    // v_uv (0..1 over the pass) maps onto them, clamped to the centres of
    // the edge texels as clamp-to-edge sampling of an image of exactly that
    // size would. A select, not a branch: the samples below stay in uniform
    // control flow (implicit derivatives).
    vec2 content = max(p.params.xy, vec2(1.0));
    vec2 size = vec2(textureSize(sampler2D(u_texture, u_sampler), 0));
    vec2 layer_uv = clamp(v_uv * content, vec2(0.5), content - vec2(0.5)) / size;
    vec2 uv = mix(v_uv, layer_uv, bvec2((flags & 16) != 0));

    vec4 texel = texture(sampler2D(u_texture, u_sampler), uv);
    vec4 mask = texture(sampler2D(u_mask, u_sampler), v_uv);

    vec4 color = texel * p.color0;
    if ((flags & 1) != 0) {
        color = p.color0 * texel.r;
    } else if ((flags & 2) != 0) {
        color = p.color0 * texel.a;
    }
    if ((flags & 4) != 0) {
        color = color * ((flags & 8) != 0 ? mask.r : mask.a);
    }
    frag_color = color * clip_coverage(p, gl_FragCoord.xy);
}
