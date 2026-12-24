#version 450
// The same through a combined image-sampler: the handle a constant
// buffer word the instruction reads itself.
layout(set = 0, binding = 2) uniform sampler2D c;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() { colour = textureLod(c, pc.a.xy, pc.a.z); }
