#version 450
// textureLodOffset: one texel to the right of a.xy, level zero.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLodOffset(sampler2D(t, s), pc.a.xy, 0.0, ivec2(1, 0)); }
