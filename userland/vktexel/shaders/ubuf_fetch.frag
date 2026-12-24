#version 450
// Case 1: a uniform texel buffer in a pixel shader. An R32_UINT view at
// byte 16 of v[i] = 1000 + 7i: texels 0, 5 and 59 are v[4], v[9] and
// v[63]; texel 60 is one past the view's 60 and must read 0.
layout(set = 0, binding = 0) uniform usamplerBuffer u;
layout(location = 0) out uvec4 o;
void main() {
    o = uvec4(texelFetch(u, 0).x, texelFetch(u, 5).x, texelFetch(u, 59).x, texelFetch(u, 60).x);
}
