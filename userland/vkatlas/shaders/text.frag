#version 450
// Text as Skia draws it from an atlas of coverage: the glyph's texel,
// sampled with Skia's bias, times the colour. `select` says which
// components of the texel are the coverage - red alone for an R8 atlas
// seen as it is, all four for one whose view or format puts the coverage
// in alpha and zero in the rest.
layout(set = 0, binding = 0) uniform sampler2D atlas;
layout(push_constant) uniform P { vec2 to_clip; vec2 atlas_inv; vec4 select; uint what; } p;
layout(location = 0) in vec4 v_colour;
layout(location = 1) in vec2 v_uv;
layout(location = 0) out vec4 o;
void main() {
    o = v_colour * dot(texture(atlas, v_uv, -0.475), p.select);
}
