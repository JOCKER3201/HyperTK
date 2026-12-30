#version 450
// HyperTK, no upstream counterpart: the downsampling pass of the dual
// Kawase blur (the filter of M. Bjørge, "Bandwidth-Efficient Rendering",
// SIGGRAPH 2015): the centre and four diagonal neighbours at `offset`
// half texels, weighted 4:1:1:1:1.

layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in int v_index;
layout(location = 0) out vec4 frag_color;

layout(set = 1, binding = 0) uniform texture2D u_texture;
layout(set = 2, binding = 0) uniform sampler u_sampler;

// The source level covers the top-left `params.xy` texels of its pool
// image (which may be larger): coordinates are taken in those texels and
// clamped to the centres of its edge texels, which is what clamp-to-edge
// sampling of an image of exactly that size gives.
vec2 tap(vec2 at, vec2 content, vec2 texel) {
    return clamp(at, vec2(0.5), content - vec2(0.5)) * texel;
}

void main() {
    Prim p = prims[v_index];
    vec2 content = p.params.xy;
    vec2 texel = 1.0 / vec2(textureSize(sampler2D(u_texture, u_sampler), 0));
    vec2 c = v_uv * content;
    vec2 h = vec2(0.5 * p.params.z);
    vec4 sum = texture(sampler2D(u_texture, u_sampler), tap(c, content, texel)) * 4.0;
    sum += texture(sampler2D(u_texture, u_sampler), tap(c - h, content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + h, content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(h.x, -h.y), content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c - vec2(h.x, -h.y), content, texel));
    frag_color = sum * 0.125;
}
