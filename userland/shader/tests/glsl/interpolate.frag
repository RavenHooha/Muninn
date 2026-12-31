#version 450
// The interpolation functions and the position of a shader run for each
// sample: interpolateAtCentroid, AtSample (a sample known when compiled,
// and one that is not), AtOffset (the same two ways), gl_FragCoord
// beside gl_SampleID.
layout(location = 0) in vec3 a;
layout(location = 1) noperspective in vec2 b;
layout(push_constant) uniform P { vec2 offset; int which; } pc;
layout(location = 0) out vec4 colour;
void main() {
    vec3 c = interpolateAtCentroid(a);
    vec3 s = interpolateAtSample(a, 2) + interpolateAtSample(a, pc.which);
    vec2 o = interpolateAtOffset(b, vec2(0.25, -0.25)) + interpolateAtOffset(b, pc.offset);
    colour = vec4(c.x + s.y, o.x, o.y + gl_FragCoord.x, float(gl_SampleID));
}
