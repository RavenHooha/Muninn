#version 450
// The passthrough vertex shader: one attribute in, clip position out.
// Exactly what Muninn's first triangle will run.
layout(location = 0) in vec3 pos;
void main() {
    gl_Position = vec4(pos, 1.0);
}
