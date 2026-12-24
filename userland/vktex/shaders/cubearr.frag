#version 450
// Cube b.x of a cube array, in a direction (a.xyz), at a level (a.w).
layout(set = 0, binding = 0) uniform textureCubeArray t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(samplerCubeArray(t, s), vec4(pc.a.xyz, pc.b.x), pc.a.w); }
