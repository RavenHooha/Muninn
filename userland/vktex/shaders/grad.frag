#version 450
// textureGrad: gradients of a.z texture widths across x and y.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureGrad(sampler2D(t, s), pc.a.xy, vec2(pc.a.z, 0.0), vec2(0.0, pc.a.z)); }
