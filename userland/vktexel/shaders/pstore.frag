#version 450
// Case 9: stores from a pixel shader. Each of the 4x4 pixels stores
// 100x + y + 7 into an R32_UINT storage image at its own coordinate,
// adds 1 to texel 0 of an R32_UINT storage texel buffer, and writes its
// colour, (51, 102, 153, 255) / 255, as usual.
layout(set = 0, binding = 0, r32ui) uniform uimage2D im;
layout(set = 0, binding = 1, r32ui) uniform uimageBuffer counter;
layout(location = 0) out vec4 colour;
void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    imageStore(im, p, uvec4(uint(100 * p.x + p.y + 7)));
    imageAtomicAdd(counter, 0, 1u);
    colour = vec4(0.2, 0.4, 0.6, 1.0);
}
