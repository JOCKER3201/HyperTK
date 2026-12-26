#version 450

// The frame: a band around the screen with a rounded cutout (the window area), as a signed distance field with an
// elevation shadow. The dock's strip is part of the band, so there is nothing else to join to it. While all apps comes
// in, led by the dock, the band has a bar where the dock is, joining the bands on either side of it, and two cutouts:
// the windows' (cutout) beyond the dock and all apps' (drawerCutout) between the dock and its edge, which is filled
// with all apps' surface under the band's shadow (all apps draws its content over it). While the shade comes in, the
// windows' cutout fills the same way with the shade's surface (shadeColor, its alpha the shade's), one surface with the
// band. A cutout with no width or no height is not there. From DankMaterialShell (Shaders/frag/connected_arc.frag),
// copyright (c) 2025 Avenge Media LLC, MIT license (LICENSES/MIT-DankMaterialShell.txt).

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float widthPx;
    float heightPx;
    float cutoutRadius;
    vec4 cutout;        // inner cutout edges in px: x=left y=top z=right w=bottom
    vec4 drawerCutout;  // all apps' cutout, the same way; empty while all apps is closed
    vec4 surfaceColor;  // straight (non-premultiplied) rgba
    vec4 drawerColor;   // all apps' surface, straight rgba
    vec4 shadowColor;   // straight rgba; a = 0 disables both shadow terms
    vec4 shadowParam;   // key: x = blur px, y = spread px, z,w = offset px
    vec4 ambientParam;  // ambient: x = blur px, y = spread px, z = alpha
    vec4 shadeColor;    // the shade's surface in the windows' cutout, straight rgba; a = 0 while the shade is closed
} ubuf;

float sdRoundBox(vec2 p, vec2 c, vec2 hs, float r) {
    r = min(r, min(hs.x, hs.y));
    vec2 q = abs(p - c) - hs + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0))) - r;
}

// The distance to a cutout's edge: negative inside it; far away when it is empty.
float cutoutDist(vec2 px, vec4 edges) {
    if (edges.z <= edges.x || edges.w <= edges.y)
        return 1e6;
    vec2 c = vec2((edges.x + edges.z) * 0.5, (edges.y + edges.w) * 0.5);
    vec2 h = vec2((edges.z - edges.x) * 0.5, (edges.w - edges.y) * 0.5);
    return sdRoundBox(px, c, h, ubuf.cutoutRadius);
}

// The distance to the band: negative inside it, positive in a cutout.
float sceneDist(vec2 px) {
    return -min(cutoutDist(px, ubuf.cutout), cutoutDist(px, ubuf.drawerCutout));
}

void main() {
    vec2 px = qt_TexCoord0 * vec2(ubuf.widthPx, ubuf.heightPx);
    float d = sceneDist(px);
    float fw = max(fwidth(d), 1e-4);
    // All apps' surface, in its cutout and a little under the band beside it, so that the band's soft edge lies on it
    // and not on the windows below; the shade's in the windows' cutout the same way.
    float drawerCov = 1.0 - smoothstep(-fw, fw, cutoutDist(px, ubuf.drawerCutout) - 2.0 * fw);
    vec4 drawer = vec4(ubuf.drawerColor.rgb, 1.0) * (ubuf.drawerColor.a * drawerCov);
    if (ubuf.shadeColor.a > 0.0) {
        float shadeCov = 1.0 - smoothstep(-fw, fw, cutoutDist(px, ubuf.cutout) - 2.0 * fw);
        drawer += vec4(ubuf.shadeColor.rgb, 1.0) * (ubuf.shadeColor.a * shadeCov) * (1.0 - drawer.a);
    }
    // Most of the screen is a cutout's interior, far from any edge: skip the shadow pass (a second sceneDist) there.
    float reach = max(ubuf.shadowParam.x + ubuf.shadowParam.y + length(ubuf.shadowParam.zw), ubuf.ambientParam.x + ubuf.ambientParam.y) + fw;
    if (d > reach) {
        fragColor = drawer * (ubuf.surfaceColor.a * ubuf.qt_Opacity);
        return;
    }
    float cov = 1.0 - smoothstep(-fw, fw, d);
    vec4 col = vec4(ubuf.surfaceColor.rgb, 1.0) * cov;
    // Under the band: the shadow it casts into the cutouts, over all apps' surface.
    vec4 under = drawer;
    if (ubuf.shadowColor.a > 0.0 && col.a < 0.999) {
        float dk = sceneDist(px - ubuf.shadowParam.zw) - ubuf.shadowParam.y;
        float bk = max(ubuf.shadowParam.x, fw);
        float covK = 1.0 - smoothstep(-bk, bk, dk);
        float ba = max(ubuf.ambientParam.x, fw);
        float covA = 1.0 - smoothstep(-ba, ba, d - ubuf.ambientParam.y);
        float sh = 1.0 - (1.0 - covK * ubuf.shadowColor.a) * (1.0 - covA * ubuf.ambientParam.z);
        under = vec4(ubuf.shadowColor.rgb, 1.0) * sh + drawer * (1.0 - sh);
    }
    col += under * (1.0 - col.a);
    fragColor = col * (ubuf.surfaceColor.a * ubuf.qt_Opacity);
}
