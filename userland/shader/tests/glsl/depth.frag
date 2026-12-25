#version 450
// A pixel shader that writes its depth and a colour target past the
// first (2026-12-24: FragDepth stopped one of Monsters & Memories'
// shaders). The outputs land in packed registers - RT1 alone in R0..R3,
// then the sample mask's slot, then the depth - as NAK places them.
layout(location = 0) in vec4 c;
layout(location = 1) out vec4 o1;
void main() {
    o1 = c * 2.0;
    gl_FragDepth = c.w * 0.5;
}
