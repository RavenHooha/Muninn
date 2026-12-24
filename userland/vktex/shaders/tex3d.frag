#version 450
// A 3D texture at (a.xyz), level a.w.
layout(set = 0, binding = 0) uniform texture3D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(sampler3D(t, s), pc.a.xyz, pc.a.w); }
