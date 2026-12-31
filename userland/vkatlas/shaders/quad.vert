#version 450
// A glyph quad's vertex as Chrome hands it over (Skia through ANGLE and
// DXVK): a place in pixels of the target, a colour of four bytes, where in
// the atlas in texels as unsigned shorts, and four signed shorts - here a
// step added to the place and a step added to the atlas coordinates, so
// that a short read wrongly lands the quad or its texels elsewhere.
layout(location = 0) in vec2 pos;
layout(location = 1) in vec4 colour;
layout(location = 2) in uvec2 uv;
layout(location = 3) in ivec4 step;
layout(push_constant) uniform P { vec2 to_clip; vec2 atlas_inv; vec4 select; uint what; } p;
layout(location = 0) out vec4 v_colour;
layout(location = 1) out vec2 v_uv;
layout(location = 2) flat out uvec2 f_uv;
layout(location = 3) flat out ivec4 f_step;
void main() {
    gl_Position = vec4((pos + vec2(step.xy)) * p.to_clip - 1.0, 0.0, 1.0);
    v_uv = (vec2(uv) + vec2(step.zw)) * p.atlas_inv;
    v_colour = colour;
    f_uv = uv;
    f_step = step;
}
