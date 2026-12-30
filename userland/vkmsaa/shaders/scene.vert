#version 450
// A position with depth and a colour per vertex, straight through to
// clip space (w = 1): VKDEPTH's vertex shader.
layout(location = 0) in vec3 pos;
layout(location = 1) in vec3 col;
layout(location = 0) out vec3 v_col;
void main() {
    gl_Position = vec4(pos, 1.0);
    v_col = col;
}
