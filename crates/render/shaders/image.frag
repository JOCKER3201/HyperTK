#version 450
// HyperTK, no upstream counterpart: textured primitives (images, glyphs
// from the atlases, offscreen layers when composited).
//
// Flags (xform1.w): 1 the texture is coverage in its red channel (R8 glyph
// atlas, alpha textures), 2 colorise (keep only the texel's alpha), 4
// multiply by the mask texture's alpha, 8 the mask is coverage in its red
// channel (an R8 texture). color0 multiplies the result.

layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in int v_index;
layout(location = 0) out vec4 frag_color;

layout(set = 1, binding = 0) uniform texture2D u_texture;
layout(set = 2, binding = 0) uniform sampler u_sampler;
layout(set = 3, binding = 0) uniform texture2D u_mask;

void main() {
    // Samples first, in uniform control flow (implicit derivatives).
    vec4 texel = texture(sampler2D(u_texture, u_sampler), v_uv);
    vec4 mask = texture(sampler2D(u_mask, u_sampler), v_uv);

    Prim p = prims[v_index];
    int flags = int(p.xform1.w);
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
