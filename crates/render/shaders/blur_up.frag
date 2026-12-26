#version 450
// HyperTK, no upstream counterpart: the upsampling pass of the dual Kawase
// blur: eight neighbours on a diamond at `offset` half texels, the
// diagonal ones weighted twice.

layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in int v_index;
layout(location = 0) out vec4 frag_color;

layout(set = 1, binding = 0) uniform texture2D u_texture;
layout(set = 2, binding = 0) uniform sampler u_sampler;

void main() {
    Prim p = prims[v_index];
    vec2 h = p.params.xy * p.params.z;
    vec4 sum = texture(sampler2D(u_texture, u_sampler), v_uv + vec2(-2.0 * h.x, 0.0));
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(-h.x, h.y)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(0.0, 2.0 * h.y));
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(h.x, h.y)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(2.0 * h.x, 0.0));
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(h.x, -h.y)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(0.0, -2.0 * h.y));
    sum += texture(sampler2D(u_texture, u_sampler), v_uv + vec2(-h.x, -h.y)) * 2.0;
    frag_color = sum / 12.0;
}
