#version 450
// textureSize at level a.z and textureQueryLevels of a 2D array, as
// bytes: width, height, layers, levels.
layout(set = 0, binding = 0) uniform texture2DArray t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() {
    ivec3 size = textureSize(sampler2DArray(t, s), int(pc.a.z));
    int levels = textureQueryLevels(sampler2DArray(t, s));
    colour = vec4(vec3(size), float(levels)) / 255.0;
}
