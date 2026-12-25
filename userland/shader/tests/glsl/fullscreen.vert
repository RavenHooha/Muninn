#version 450
// A full-screen triangle from the vertex index alone, the way HDRP's
// blits and DXVK's meta shaders make one: the texture coordinate's bits
// put together with bitfieldInsert. The vertex shader of the pipeline
// that took Monsters & Memories' channel down (2026-12-25) is this shape.
layout(location = 0) out vec2 uv;
void main() {
    uint id = uint(gl_VertexIndex);
    uint x = bitfieldInsert(0u, id, 1, 1);
    uint y = id & 2u;
    uv = vec2(float(x), float(y));
    gl_Position = vec4(float(x) * 2.0 - 1.0, float(y) * 2.0 - 1.0, 0.0, 1.0);
}
