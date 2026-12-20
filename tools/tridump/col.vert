#version 450
// Position and colour in, colour interpolated across the triangle.
layout(location = 0) in vec2 pos;
layout(location = 1) in vec3 col;
layout(location = 0) out vec3 v_col;
void main() {
    gl_Position = vec4(pos, 0.0, 1.0);
    v_col = col;
}
