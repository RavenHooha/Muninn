#version 450
// Case 1: textureSize of both uniform texel buffer views - the R32_UINT
// one (60 texels) and the RGBA8 one over the whole 512 bytes (128).
layout(set = 0, binding = 0) uniform usamplerBuffer u;
layout(set = 0, binding = 1) uniform samplerBuffer f;
layout(location = 0) out uvec4 o;
void main() {
    o = uvec4(uint(textureSize(u)), uint(textureSize(f)), 0u, 0u);
}
