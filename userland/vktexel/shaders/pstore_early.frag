#version 450
// Case 9b: the same pixel shader with early fragment tests. The depth
// test (LESS against a depth cleared to 0) kills every fragment before
// the shader runs, so no store, no add and no colour may land.
layout(early_fragment_tests) in;
layout(set = 0, binding = 0, r32ui) uniform uimage2D im;
layout(set = 0, binding = 1, r32ui) uniform uimageBuffer counter;
layout(location = 0) out vec4 colour;
void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    imageStore(im, p, uvec4(uint(100 * p.x + p.y + 7)));
    imageAtomicAdd(counter, 0, 1u);
    colour = vec4(0.2, 0.4, 0.6, 1.0);
}
