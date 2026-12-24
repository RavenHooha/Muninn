#version 450
// A depth comparison at level zero (SampleCmpLevelZero): reference a.z.
// Passing is red, failing green.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform samplerShadow s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() {
    float r = textureLod(sampler2DShadow(t, s), vec3(pc.a.xy, pc.a.z), 0.0);
    colour = vec4(r, 1.0 - r, 0.0, 1.0);
}
