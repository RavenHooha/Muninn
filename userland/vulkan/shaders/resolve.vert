#version 450
// The driver's own: one triangle over the whole viewport, from the
// vertex index alone - (-1,-1), (3,-1), (-1,3). The viewport and the
// scissor are the rectangle a resolve writes.
void main() {
    gl_Position = vec4(float((gl_VertexIndex & 1) * 4 - 1), float((gl_VertexIndex & 2) * 2 - 1), 0.0, 1.0);
}
