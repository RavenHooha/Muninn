#version 450
// Two triangles covering the target (vertices 0-2 and 3-5), each
// coloured by which it is, for the pass-through geometry shader.
layout(location = 0) out vec4 v_color;
void main() {
    uint k = uint(gl_VertexIndex);
    uint t = k / 3u, j = k % 3u;
    // Triangle 0: (-1,-1) (1,-1) (-1,1); triangle 1: (1,-1) (1,1) (-1,1).
    float x = t == 0u ? (j == 1u ? 1.0 : -1.0) : (j == 2u ? -1.0 : 1.0);
    float y = t == 0u ? (j == 2u ? 1.0 : -1.0) : (j == 0u ? -1.0 : 1.0);
    gl_Position = vec4(x, y, 0.5, 1.0);
    v_color = vec4(0.0, 0.0, float(80u + 20u * t) / 255.0, 1.0);
}
