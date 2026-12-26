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

void main() {
    Prim p = prims[v_index];
    vec2 h = p.params.xy * p.params.z;
    vec4 sum = texture(sampler2D(u_texture, u_sampler), v_uv) * 4.0;
    sum += texture(sampler2D(u_texture, u_sampler), v_uv - h);
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + h);
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(h.x, -h.y));
    sum += texture(sampler2D(u_texture, u_sampler), v_uv - vec2(h.x, -h.y));
    frag_color = sum * 0.125;
}
