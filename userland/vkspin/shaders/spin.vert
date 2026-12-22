#version 450
// A textured square placed by a matrix from a uniform buffer.
layout(set = 0, binding = 1) uniform Square {
    mat4 transform;
    vec4 tint;
} square;
layout(location = 0) in vec2 pos;
layout(location = 1) in vec2 uv;
layout(location = 0) out vec2 v_uv;
void main() {
    gl_Position = square.transform * vec4(pos, 0.0, 1.0);
    v_uv = uv;
}
