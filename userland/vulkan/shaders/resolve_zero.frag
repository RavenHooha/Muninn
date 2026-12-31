#version 450
#extension GL_EXT_samplerless_texture_functions : require
// The driver's own: a pixel of a resolve is sample zero of the source's
// pixel, as it is - for an integer format, which has no mean, and for
// VK_RESOLVE_MODE_SAMPLE_ZERO. The four words go from the fetch to the
// output untouched, so the same code serves every format.
layout(set = 0, binding = 0) uniform texture2DMSArray src;
layout(set = 0, binding = 1) uniform Where { ivec2 offset; int layer; } where;
layout(location = 0) out vec4 colour;
void main() {
    colour = texelFetch(src, ivec3(ivec2(gl_FragCoord.xy) + where.offset, where.layer), 0);
}
