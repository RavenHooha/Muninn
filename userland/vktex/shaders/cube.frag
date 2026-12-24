#version 450
// A cube in a direction (a.xyz), at a level (a.w).
layout(set = 0, binding = 0) uniform textureCube t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(samplerCube(t, s), pc.a.xyz, pc.a.w); }
