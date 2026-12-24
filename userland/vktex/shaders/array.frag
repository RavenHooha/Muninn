#version 450
// A layer of a 2D array (a.w), at a level (a.z).
layout(set = 0, binding = 0) uniform texture2DArray t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(sampler2DArray(t, s), vec3(pc.a.xy, pc.a.w), pc.a.z); }
