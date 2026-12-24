#version 450
// An implicit-LOD sample with a bias (a.z): the coordinates step a.xy
// texture widths a pixel, so the level they make is known.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = texture(sampler2D(t, s), gl_FragCoord.xy * pc.a.xy, pc.a.z); }
