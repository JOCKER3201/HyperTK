#version 450
// HyperTK, no upstream counterpart: the vertex stage of shader nodes (Qt's
// ShaderEffect contract). A four-vertex strip over the unit square;
// qt_Matrix maps it onto the node's rectangle in clip space, so
// qt_TexCoord0 runs 0..1 over the rectangle.

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
};

layout(location = 0) out vec2 qt_TexCoord0;

void main() {
    int vertex = int(gl_VertexIndex);
    vec2 corner = vec2(float(vertex & 1), float(vertex >> 1));
    qt_TexCoord0 = corner;
    gl_Position = qt_Matrix * vec4(corner, 0.0, 1.0);
}
