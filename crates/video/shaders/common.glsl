// HyperTK, no upstream counterpart: declarations shared by the player's
// shaders (build.rs inserts this file after each shader's #version line;
// naga has no #include). The equations are written from ITU-T H.273 (range
// and matrix), SMPTE ST 2084 (PQ), ITU-R BT.2100 (HLG), BT.2390 (the EETF),
// E. Reinhard et al. 2002 (equation 4) and J. Hable, GDC 2010; they mirror
// src/player/hdr.rs.

// One push constant block for every stage (128 bytes).
//   dst_rect   fragment: where the picture lands in the target (x, y, w, h,
//              target pixels); compute: the visible rectangle in picture
//              pixels.
//   src_rect   the visible picture in normalised image coordinates (u0, v0,
//              u1, v1).
//   src_clamp  sampling bounds: src_rect shrunk by half a texel.
//   range      Y' = (s - range.x) * range.y, C = (s - range.z) * range.w for a
//              normalised sample s.
//   coeffs     Kr, Kb, the target peak (cd/m²), the source peak without
//              detection (cd/m²).
//   luma       the content primaries' luminance coefficients (r, g, b), and
//              the largest code of the target (255 or 1023).
//   mode       path (0 SDR, 1 tone mapped, 2 passthrough), transfer (0 SDR,
//              1 PQ, 2 HLG), curve (0 BT.2390, 1 Reinhard, 2 Hable, 3 clip),
//              flags (FLAG_*).
//   chroma     the chroma position's offset in normalised coordinates (x,
//              y) and half a chroma sample (1 / luma width, 1 / luma
//              height).
layout(push_constant) uniform Params {
    vec4 dst_rect;
    vec4 src_rect;
    vec4 src_clamp;
    vec4 range;
    vec4 coeffs;
    vec4 luma;
    ivec4 mode;
    vec4 chroma;
} p;

// The frame's planes (src/player/convert.rs copies them): luma in R,
// chroma with Cb in R and Cr in G; one bilinear sampler.
layout(set = 0, binding = 0) uniform sampler2D luma_plane;
layout(set = 0, binding = 1) uniform sampler2D chroma_plane;

const int FLAG_DITHER = 1;
const int FLAG_IDENTITY = 2;
const int FLAG_BT2020_TO_BT709 = 4;
const int FLAG_DETECTION = 8;
const int FLAG_RESET = 16;

const int PATH_SDR = 0;
const int PATH_TONE_MAPPED = 1;
const int PATH_PASSTHROUGH = 2;

const int TRANSFER_SDR = 0;
const int TRANSFER_PQ = 1;
const int TRANSFER_HLG = 2;

const float PQ_M1 = 0.1593017578125;
const float PQ_M2 = 78.84375;
const float PQ_C1 = 0.8359375;
const float PQ_C2 = 18.8515625;
const float PQ_C3 = 18.6875;
const float HLG_A = 0.17883277;
const float HLG_B = 0.28466892;
const float HLG_C = 0.55991073;
const float HLG_PEAK = 1000.0;
const float SDR_WHITE = 203.0;

// The normalised Y', Cb, Cr at picture coordinates `uv`, clamped to the
// visible picture.
vec3 sample_ycc(vec2 uv) {
    vec2 luma_uv = clamp(uv, p.src_clamp.xy, p.src_clamp.zw);
    vec2 chroma_uv = min(max(uv + p.chroma.xy, p.src_rect.xy + p.chroma.zw),
        p.src_rect.zw - p.chroma.zw);
    float y = textureLod(luma_plane, luma_uv, 0.0).r;
    vec2 c = textureLod(chroma_plane, chroma_uv, 0.0).rg;
    return vec3(y, c.x, c.y);
}

// Normalised Y', Cb, Cr to non-linear R'G'B'.
vec3 decode_rgb(vec3 ycc) {
    float y = (ycc.x - p.range.x) * p.range.y;
    float cb = (ycc.y - p.range.z) * p.range.w;
    float cr = (ycc.z - p.range.z) * p.range.w;
    if ((p.mode.w & FLAG_IDENTITY) != 0) {
        return vec3(cr, y, cb);
    }
    float kr = p.coeffs.x;
    float kb = p.coeffs.y;
    float kg = 1.0 - kr - kb;
    float r = y + (2.0 - 2.0 * kr) * cr;
    float b = y + (2.0 - 2.0 * kb) * cb;
    float g = (y - kr * r - kb * b) / kg;
    return vec3(r, g, b);
}

float pq_eotf(float e) {
    float ep = pow(clamp(e, 0.0, 1.0), 1.0 / PQ_M2);
    return 10000.0 * pow(max(ep - PQ_C1, 0.0) / (PQ_C2 - PQ_C3 * ep), 1.0 / PQ_M1);
}

float pq_inverse_eotf(float nits) {
    float y = pow(clamp(nits / 10000.0, 0.0, 1.0), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y), PQ_M2);
}

vec3 pq_eotf3(vec3 e) {
    return vec3(pq_eotf(e.x), pq_eotf(e.y), pq_eotf(e.z));
}

vec3 pq_inverse_eotf3(vec3 nits) {
    return vec3(pq_inverse_eotf(nits.x), pq_inverse_eotf(nits.y), pq_inverse_eotf(nits.z));
}

float hlg_inverse_oetf(float e) {
    e = clamp(e, 0.0, 1.0);
    if (e <= 0.5) {
        return e * e / 3.0;
    }
    return (exp((e - HLG_C) / HLG_A) + HLG_B) / 12.0;
}

// HLG signal to display light in cd/m² for a 1000 cd/m² display (system
// gamma 1.2).
vec3 hlg_to_nits(vec3 e) {
    vec3 scene = vec3(hlg_inverse_oetf(e.x), hlg_inverse_oetf(e.y), hlg_inverse_oetf(e.z));
    float ys = dot(scene, vec3(0.2627, 0.6780, 0.0593));
    if (ys <= 0.0) {
        return vec3(0.0);
    }
    return HLG_PEAK * pow(ys, 0.2) * scene;
}

// Non-linear HDR R'G'B' to linear light in cd/m².
vec3 hdr_to_nits(vec3 rgb) {
    if (p.mode.y == TRANSFER_HLG) {
        return hlg_to_nits(rgb);
    }
    return pq_eotf3(rgb);
}

// The BT.2390 EETF with zero black levels on both sides, in PQ space.
float bt2390(float nits, float source_peak, float target_peak) {
    float black = pq_inverse_eotf(0.0);
    float range = pq_inverse_eotf(source_peak) - black;
    if (range <= 0.0) {
        return nits;
    }
    float e1 = clamp((pq_inverse_eotf(nits) - black) / range, 0.0, 1.0);
    float max_lum = min((pq_inverse_eotf(target_peak) - black) / range, 1.0);
    float ks = 1.5 * max_lum - 0.5;
    float e2 = e1;
    if (e1 >= ks && ks < 1.0) {
        float t = (e1 - ks) / (1.0 - ks);
        float t2 = t * t;
        float t3 = t2 * t;
        e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks)
            + (-2.0 * t3 + 3.0 * t2) * max_lum;
    }
    return min(pq_eotf(e2 * range + black), target_peak);
}

float hable_raw(float x) {
    const float A = 0.15;
    const float B = 0.50;
    const float C = 0.10;
    const float D = 0.20;
    const float E = 0.02;
    const float F = 0.30;
    return (x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F) - E / F;
}

// The tone curve on one luminance (hdr.rs `tone_map`).
float tone_map(float nits, float source_peak, float target_peak) {
    if (nits <= 0.0) {
        return 0.0;
    }
    if (source_peak <= target_peak) {
        return nits;
    }
    nits = min(nits, source_peak);
    int curve = p.mode.z;
    if (curve == 1) {
        float x = nits / target_peak;
        float w = source_peak / target_peak;
        return target_peak * x * (1.0 + x / (w * w)) / (1.0 + x);
    }
    if (curve == 2) {
        float w = hable_raw(source_peak / target_peak);
        if (w <= 0.0) {
            return 0.0;
        }
        return target_peak * hable_raw(nits / target_peak) / w;
    }
    if (curve == 3) {
        return min(nits, target_peak);
    }
    return bt2390(nits, source_peak, target_peak);
}

// The curve applied to max(R, G, B), the ratio scaling all three.
vec3 tone_map_rgb(vec3 nits, float source_peak, float target_peak) {
    float m = max(nits.x, max(nits.y, nits.z));
    if (m <= 0.0) {
        return vec3(0.0);
    }
    return nits * (tone_map(m, source_peak, target_peak) / m);
}

// BT.2020 to BT.709 primaries in linear light (BT.2087).
vec3 bt2020_to_bt709(vec3 c) {
    return vec3(
        1.6605 * c.x - 0.5876 * c.y - 0.0728 * c.z,
        -0.1246 * c.x + 1.1329 * c.y - 0.0083 * c.z,
        -0.0182 * c.x - 0.1006 * c.y + 1.1187 * c.z);
}
