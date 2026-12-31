#version 450
#extension GL_EXT_samplerless_texture_functions : require
// The driver's own: a pixel of a resolve is the mean of the four samples
// of the source's pixel - each fetched by its number, as NVK's resolve
// (Mesa's vk_meta_resolve) fetches them. `where` is the source's pixel
// less the destination's, and the source's layer.
layout(set = 0, binding = 0) uniform texture2DMSArray src;
layout(set = 0, binding = 1) uniform Where { ivec2 offset; int layer; } where;
layout(location = 0) out vec4 colour;
void main() {
    ivec3 at = ivec3(ivec2(gl_FragCoord.xy) + where.offset, where.layer);
    colour = (texelFetch(src, at, 0) + texelFetch(src, at, 1) + texelFetch(src, at, 2) + texelFetch(src, at, 3)) * 0.25;
}
