#version 450
// A pixel shader that writes a storage image and a storage texel buffer
// and adds to a texel: the header must say it loads or stores and that
// it stores (texels.rs).
layout(set = 0, binding = 0, rgba8) uniform writeonly image2D im;
layout(set = 0, binding = 1, r32ui) uniform uimageBuffer tb;
layout(location = 0) out vec4 colour;
void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    imageStore(im, p, vec4(0.5));
    imageAtomicAdd(tb, p.x, 1u);
    colour = vec4(1.0);
}
