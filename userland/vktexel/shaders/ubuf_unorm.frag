#version 450
// Case 1: an R8G8B8A8_UNORM view of the same memory, one texel as four
// floats - their bits, so the target can be R32G32B32A32_UINT.
layout(set = 0, binding = 1) uniform samplerBuffer f;
layout(push_constant) uniform P { int index; } pc;
layout(location = 0) out uvec4 o;
void main() {
    o = floatBitsToUint(texelFetch(f, pc.index));
}
