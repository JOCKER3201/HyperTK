#version 450

// The default wallpaper, for a screen without a wallpaper image: the theme's surface lit by soft glows of its
// container colours (primary from the bottom-left corner, tertiary from the top-right one, secondary in between), as
// Material You tints the whole system from one source colour. Glows are round and sized by the screen's longer side,
// so the picture keeps its balance at any aspect ratio and orientation. The colours are mixed in linear light, and
// the result is dithered so that the wide, dark gradients do not band on an 8-bit screen.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float widthPx;
    float heightPx;
    vec4 baseColor;   // straight (non-premultiplied) sRGB
    vec4 glowColor1;
    vec4 glowColor2;
    vec4 glowColor3;
};

vec3 toLinear(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(0.04045, c));
}

vec3 toSrgb(vec3 c) {
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
}

// A glow centred at `centre` (a fraction of the screen's width and height) whose light reaches `reach` times the
// screen's longer side: 1 at the centre, fading smoothly towards 0.
float glow(vec2 px, vec2 centre, float reach) {
    float d = length(px - centre * vec2(widthPx, heightPx)) / (reach * max(widthPx, heightPx));
    return exp(-3.0 * d * d);
}

// Interleaved gradient noise (Jimenez, 2014): a dither without a visible pattern.
float dither(vec2 fragCoord) {
    return fract(52.9829189 * fract(dot(fragCoord, vec2(0.06711056, 0.00583715))));
}

void main() {
    vec2 px = qt_TexCoord0 * vec2(widthPx, heightPx);
    vec3 color = toLinear(baseColor.rgb);
    color = mix(color, toLinear(glowColor1.rgb), 0.9 * glow(px, vec2(0.0, 1.0), 0.95));
    color = mix(color, toLinear(glowColor2.rgb), 0.8 * glow(px, vec2(1.0, 0.0), 0.7));
    color = mix(color, toLinear(glowColor3.rgb), 0.35 * glow(px, vec2(0.62, 0.55), 0.4));
    vec3 srgb = clamp(toSrgb(color) + (dither(gl_FragCoord.xy) - 0.5) / 255.0, 0.0, 1.0);
    fragColor = vec4(srgb, 1.0) * qt_Opacity;
}
