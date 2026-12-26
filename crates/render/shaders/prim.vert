#version 450
// HyperTK, no upstream counterpart: the vertex stage of every primitive
// pipeline. Each instance is one primitive, drawn as a four-vertex strip
// over its rectangle grown by the antialiasing margin.

layout(location = 0) out vec2 v_local;
layout(location = 1) out vec2 v_uv;
layout(location = 2) flat out int v_index;

void main() {
    int instance = int(gl_InstanceIndex);
    int vertex = int(gl_VertexIndex);
    Prim p = prims[instance];
    vec2 corner = vec2(float(vertex & 1), float(vertex >> 1));
    float margin = p.xform1.z;
    vec2 local = p.rect.xy - vec2(margin) + (p.rect.zw + vec2(2.0 * margin)) * corner;
    vec2 t = (local - p.rect.xy) / max(p.rect.zw, vec2(1e-6));
    v_local = local;
    v_uv = mix(p.uv.xy, p.uv.zw, t);
    v_index = instance;
    gl_Position = vec4(p.xform0.x * local.x + p.xform0.z * local.y + p.xform1.x,
                       p.xform0.y * local.x + p.xform0.w * local.y + p.xform1.y,
                       0.0, 1.0);
}
