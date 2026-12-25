#version 450
// A dual-source blend: location 0's two colours.
layout(push_constant) uniform P { vec4 c0; vec4 c1; vec4 c2; uvec4 u; } pc;
layout(location = 0, index = 0) out vec4 src0;
layout(location = 0, index = 1) out vec4 src1;
void main() {
    src0 = pc.c0;
    src1 = pc.c1;
}
