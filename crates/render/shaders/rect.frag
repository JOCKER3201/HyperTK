#version 450
// HyperTK, no upstream counterpart: rounded rectangles as signed distance
// fields (solid, linear and radial gradient fills, a border inside the
// edge) and analytic shadows of rounded rectangles.
//
// Kinds (xform1.w): 0 solid, 1 linear gradient, 2 radial gradient,
// 3 shadow (params.x is the Gaussian's sigma in local units).

layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_uv;
layout(location = 2) flat in int v_index;
layout(location = 0) out vec4 frag_color;

// erf(x) after Abramowitz and Stegun, Handbook of Mathematical Functions,
// formula 7.1.26 (absolute error below 1.5e-7).
float erf_approx(float x) {
    float s = sign(x);
    float a = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * a);
    float poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741
        + t * (-1.453152027 + t * 1.061405429))));
    return s * (1.0 - poly * exp(-a * a));
}

vec4 gradient(Prim p, int kind, vec2 pos) {
    float t = 0.0;
    if (kind == 1) {
        vec2 dir = p.grad.zw - p.grad.xy;
        t = dot(pos - p.grad.xy, dir) / max(dot(dir, dir), 1e-12);
    } else {
        t = length(pos - p.grad.xy) / max(p.grad.z, 1e-6);
    }
    t = clamp(t, 0.0, 1.0);
    int first = int(p.params.z);
    int count = int(p.params.w);
    vec4 color = stops[first].color;
    for (int i = 1; i < count; i++) {
        Stop s0 = stops[first + i - 1];
        Stop s1 = stops[first + i];
        if (t >= s0.offset.x) {
            float span = max(s1.offset.x - s0.offset.x, 1e-6);
            color = mix(s0.color, s1.color, clamp((t - s0.offset.x) / span, 0.0, 1.0));
        }
    }
    return color;
}

void main() {
    // Derivatives first, in uniform control flow: the size of one
    // framebuffer pixel in local units.
    vec2 dx = dFdx(v_local);
    vec2 dy = dFdy(v_local);
    float px = max(sqrt(0.5 * (dot(dx, dx) + dot(dy, dy))), 1e-6);

    Prim p = prims[v_index];
    int kind = int(p.xform1.w);
    bool antialiasing = p.params.y > 0.5;
    float d = sd_round_rect(v_local, p.rect, p.radii);
    vec4 color = vec4(0.0);
    if (kind == 3) {
        float sigma = p.params.x;
        float a = 0.0;
        if (sigma > 0.0) {
            a = 0.5 - 0.5 * erf_approx(d / (sigma * 1.41421356));
        } else {
            a = edge_coverage(d, px, true);
        }
        color = p.color0 * a;
    } else {
        vec4 fill = p.color0;
        if (kind == 1 || kind == 2) {
            fill = gradient(p, kind, v_local);
        }
        float outer = edge_coverage(d, px, antialiasing);
        float bw = p.params.x;
        if (bw > 0.0) {
            vec4 inner_rect = vec4(p.rect.xy + vec2(bw), max(p.rect.zw - vec2(2.0 * bw), vec2(0.0)));
            float inner = 0.0;
            if (inner_rect.z > 0.0 && inner_rect.w > 0.0) {
                vec4 inner_radii = max(p.radii - vec4(bw), vec4(0.0));
                inner = edge_coverage(sd_round_rect(v_local, inner_rect, inner_radii), px, antialiasing);
            }
            inner = min(inner, outer);
            color = fill * inner + p.color1 * (outer - inner);
        } else {
            color = fill * outer;
        }
    }
    frag_color = color * clip_coverage(p, gl_FragCoord.xy);
}
