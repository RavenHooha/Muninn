#version 450
// A 2D texture through a separate image and sampler (DXVK's way), at
// coordinates and an explicit level from the push constants.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(sampler2D(t, s), pc.a.xy, pc.a.z); }
