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

// As in blur_down.frag: coordinates in the source level's texels (the
// top-left `params.xy` of its pool image), clamped to its edge texels.
vec2 tap(vec2 at, vec2 content, vec2 texel) {
    return clamp(at, vec2(0.5), content - vec2(0.5)) * texel;
}

void main() {
    Prim p = prims[v_index];
    vec2 content = p.params.xy;
    vec2 texel = 1.0 / vec2(textureSize(sampler2D(u_texture, u_sampler), 0));
    vec2 c = v_uv * content;
    vec2 h = vec2(0.5 * p.params.z);
    vec4 sum = texture(sampler2D(u_texture, u_sampler), tap(c + vec2(-2.0 * h.x, 0.0), content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(-h.x, h.y), content, texel)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(0.0, 2.0 * h.y), content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(h.x, h.y), content, texel)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(2.0 * h.x, 0.0), content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(h.x, -h.y), content, texel)) * 2.0;
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(0.0, -2.0 * h.y), content, texel));
    sum += texture(sampler2D(u_texture, u_sampler), tap(c + vec2(-h.x, -h.y), content, texel)) * 2.0;
    frag_color = sum / 12.0;
}
