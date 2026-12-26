#version 450

// A coloured icon drawn in one colour, like the small monochrome icons of Android's status bar: the icon's shape in
// the tint, with its light parts fainter so that a light glyph on a coloured tile stays readable.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 tint;  // straight (non-premultiplied) rgba
};

layout(binding = 1) uniform sampler2D source;

void main() {
    vec4 pixel = texture(source, qt_TexCoord0);
    // The texture is premultiplied: undo that to read the colour's lightness.
    vec3 colour = pixel.a > 0.0 ? pixel.rgb / pixel.a : vec3(0.0);
    float lightness = dot(colour, vec3(0.2126, 0.7152, 0.0722));
    float alpha = pixel.a * (1.0 - 0.65 * lightness) * tint.a * qt_Opacity;
    fragColor = vec4(tint.rgb * alpha, alpha);
}
