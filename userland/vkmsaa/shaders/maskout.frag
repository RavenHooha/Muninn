#version 450
// The vertex's colour, kept by samples 0 and 2 only: the sample mask
// written is 0x5.
layout(location = 0) in vec3 v_col;
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(v_col, 1.0);
    gl_SampleMask[0] = 0x5;
}
