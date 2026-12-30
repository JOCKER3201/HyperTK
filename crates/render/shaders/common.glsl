// HyperTK, no upstream counterpart: declarations shared by the renderer's
// shaders. build.rs inserts this file after the `#version` line of every
// shader in this directory (naga has no #include).
//
// Colours are sRGB-encoded and premultiplied; nothing here linearises
// (ARCHITECTURE.md section 6, Colour).

// One drawn primitive (std430, 13 × vec4 = 208 bytes); the Rust side is
// `prim::Prim`.
struct Prim {
    // Local coordinates to normalised device coordinates:
    // ndc = (a·x + c·y + e, b·x + d·y + f), xform0 = (a, b, c, d).
    vec4 xform0;
    // (e, f, quad margin in local units, kind or flags).
    vec4 xform1;
    // The shape rectangle in local coordinates (x, y, width, height).
    vec4 rect;
    // Corner radii: top left, top right, bottom right, bottom left.
    vec4 radii;
    // Fill, tint or text colour (premultiplied, opacity applied).
    vec4 color0;
    // Border colour (premultiplied, opacity applied).
    vec4 color1;
    // (border width or shadow sigma, antialiasing, first stop, stop count);
    // blur passes: (source level width, height in texels, offset, unused);
    // layer composites (image flag 16): (layer width, height in texels,
    // unused, unused).
    vec4 params;
    // Linear gradient: (start, end); radial: (centre, radius, unused).
    vec4 grad;
    // Texture coordinates at the rectangle's top-left and bottom-right.
    vec4 uv;
    // The rounded clip in its own coordinates; width <= 0: no clip.
    vec4 clip_rect;
    vec4 clip_radii;
    // Framebuffer pixels to clip coordinates: (a, b, c, d) and (e, f, pixel
    // size in clip units, unused).
    vec4 clip_inv0;
    vec4 clip_inv1;
};

struct Stop {
    vec4 color;
    vec4 offset;
};

layout(std430, set = 0, binding = 0) readonly buffer Prims {
    Prim prims[];
};

layout(std430, set = 0, binding = 1) readonly buffer Stops {
    Stop stops[];
};

// Signed distance from `p` to a rounded rectangle (negative inside).
float sd_round_rect(vec2 p, vec4 rect, vec4 radii) {
    vec2 half_size = rect.zw * 0.5;
    vec2 q = p - (rect.xy + half_size);
    float r = radii.x;
    if (q.x >= 0.0) {
        r = q.y < 0.0 ? radii.y : radii.z;
    } else {
        r = q.y < 0.0 ? radii.x : radii.w;
    }
    vec2 d = abs(q) - half_size + vec2(r);
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2(0.0))) - r;
}

// Coverage of a pixel whose centre is at distance `d`; `px` is the size of
// one framebuffer pixel in the units of `d`.
float edge_coverage(float d, float px, bool antialiasing) {
    if (antialiasing) {
        return clamp(0.5 - d / px, 0.0, 1.0);
    }
    return d <= 0.0 ? 1.0 : 0.0;
}

// The innermost rounded clip of the primitive at this fragment.
float clip_coverage(Prim p, vec2 frag) {
    if (p.clip_rect.z <= 0.0) {
        return 1.0;
    }
    vec2 q = vec2(p.clip_inv0.x * frag.x + p.clip_inv0.z * frag.y + p.clip_inv1.x,
                  p.clip_inv0.y * frag.x + p.clip_inv0.w * frag.y + p.clip_inv1.y);
    float d = sd_round_rect(q, p.clip_rect, p.clip_radii);
    return clamp(0.5 - d / max(p.clip_inv1.z, 1e-6), 0.0, 1.0);
}
