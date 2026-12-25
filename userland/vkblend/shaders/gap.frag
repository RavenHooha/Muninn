#version 450
// Locations 0 and 2: location 1 is not written.
layout(push_constant) uniform P { vec4 c0; vec4 c1; vec4 c2; uvec4 u; } pc;
layout(location = 0) out vec4 o0;
layout(location = 2) out vec4 o2;
void main() {
    o0 = pc.c0;
    o2 = pc.c2;
}
