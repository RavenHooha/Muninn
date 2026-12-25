#version 450
// Four targets, each its own push constant.
layout(push_constant) uniform P { vec4 c0; vec4 c1; vec4 c2; uvec4 u; } pc;
layout(location = 0) out vec4 o0;
layout(location = 1) out vec4 o1;
layout(location = 2) out vec4 o2;
layout(location = 3) out uint o3;
void main() {
    o0 = pc.c0;
    o1 = pc.c1;
    o2 = pc.c2;
    o3 = pc.u.x;
}
