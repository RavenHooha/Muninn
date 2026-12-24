#version 450
// texelFetch from a 2D array: texel b.xy of layer b.z at level b.w.
layout(set = 0, binding = 0) uniform texture2DArray t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = texelFetch(sampler2DArray(t, s), ivec3(pc.b.xyz), int(pc.b.w)); }
