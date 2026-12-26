#version 450
// HyperTK, no upstream counterpart: a triangle that covers the target
// (vertices (-1,-1), (3,-1), (-1,3)); the fragment stage works in target
// pixels (gl_FragCoord).

void main() {
    int vertex = int(gl_VertexIndex);
    vec2 corner = vec2(float((vertex << 1) & 2), float(vertex & 2));
    gl_Position = vec4(corner * 2.0 - vec2(1.0), 0.0, 1.0);
}
