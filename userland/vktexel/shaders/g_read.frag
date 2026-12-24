#version 450
// Case 7: the pixel shader reads what the compute shader wrote - the
// buffer through a uniform texel buffer view of the same memory, the
// image through a sampled view: texel at.x, and image texel at.yz as
// bytes.
layout(set = 0, binding = 0) uniform usamplerBuffer u;
layout(set = 0, binding = 1) uniform texture2D t;
layout(set = 0, binding = 2) uniform sampler s;
layout(push_constant) uniform P { ivec4 at; } pc;
layout(location = 0) out uvec4 o;
void main() {
    vec4 c = texelFetch(sampler2D(t, s), pc.at.yz, 0);
    o = uvec4(texelFetch(u, pc.at.x).x, uint(c.r * 255.0 + 0.5), uint(c.g * 255.0 + 0.5), uint(c.b * 255.0 + 0.5));
}
