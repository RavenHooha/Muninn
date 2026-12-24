#version 450
// textureGather of the red component at a.xy.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureGather(sampler2D(t, s), pc.a.xy, 0); }
