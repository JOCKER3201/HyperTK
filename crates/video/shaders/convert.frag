#version 450
// HyperTK, no upstream counterpart: decoded Y'CbCr to the target's RGB
// (src/player/convert.rs has the rules): placement, range and matrix
// (H.273), the output path of src/player/hdr.rs, 4×4 ordered dithering.

// The peak detector's state (src/player/peak.rs).
layout(set = 1, binding = 0, std430) readonly buffer PeakState {
    float frame_peak;
    float frame_average;
    float peak;
    float average;
    uint frames;
} state;

layout(location = 0) out vec4 color;

// The source peak of the tone curve.
float source_peak() {
    if ((p.mode.w & FLAG_DETECTION) != 0 && state.frames > 0u) {
        return clamp(state.peak, 1.0, 10000.0);
    }
    return p.coeffs.w;
}

void main() {
    vec2 rel = (gl_FragCoord.xy - p.dst_rect.xy) / p.dst_rect.zw;
    if (rel.x < 0.0 || rel.y < 0.0 || rel.x >= 1.0 || rel.y >= 1.0) {
        color = vec4(0.0, 0.0, 0.0, 1.0);
        return;
    }
    vec2 uv = mix(p.src_rect.xy, p.src_rect.zw, rel);
    vec3 rgb = decode_rgb(sample_ycc(uv));
    int path = p.mode.x;
    bool convert_primaries = (p.mode.w & FLAG_BT2020_TO_BT709) != 0;
    if (path == PATH_SDR) {
        if (convert_primaries) {
            vec3 lin = pow(max(rgb, vec3(0.0)), vec3(2.4));
            lin = max(bt2020_to_bt709(lin), vec3(0.0));
            rgb = pow(lin, vec3(1.0 / 2.4));
        }
    } else if (path == PATH_TONE_MAPPED) {
        vec3 nits = tone_map_rgb(hdr_to_nits(rgb), source_peak(), SDR_WHITE);
        if (convert_primaries) {
            nits = bt2020_to_bt709(nits);
        }
        vec3 lin = max(nits, vec3(0.0)) / SDR_WHITE;
        rgb = pow(lin, vec3(1.0 / 2.2));
    } else {
        float target = p.coeffs.z;
        float peak = p.mode.y == TRANSFER_HLG ? HLG_PEAK : source_peak();
        if (p.mode.y == TRANSFER_HLG || peak > target) {
            rgb = pq_inverse_eotf3(tone_map_rgb(hdr_to_nits(rgb), peak, target));
        }
    }
    rgb = clamp(rgb, vec3(0.0), vec3(1.0));
    if ((p.mode.w & FLAG_DITHER) != 0) {
        ivec2 pixel = ivec2(gl_FragCoord.xy);
        int row = pixel.y & 3;
        int col = pixel.x & 3;
        // The 4×4 Bayer matrix 0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5
        // built from the 2×2 one (0 2 / 3 1).
        int fine = ((col & 1) * 2) ^ ((row & 1) * 3);
        int coarse = (((col >> 1) & 1) * 2) ^ (((row >> 1) & 1) * 3);
        float bayer = float(fine * 4 + coarse);
        // Rounded here: the code k is written as (k + 1/4) / max, which
        // every float-to-UNORM conversion (nearest or truncating) maps to k.
        float max_code = p.luma.w;
        vec3 code = floor(rgb * max_code + vec3((bayer + 0.5) / 16.0 - 0.5) + vec3(0.5));
        code = clamp(code, vec3(0.0), vec3(max_code));
        rgb = min((code + vec3(0.25)) / max_code, vec3(1.0));
    }
    color = vec4(rgb, 1.0);
}
