#version 450
layout(push_constant) uniform P { vec4 c0; vec4 c1; vec4 c2; uvec4 u; } pc;
layout(location = 0) out vec4 o0;
void main() { o0 = pc.c0; }
