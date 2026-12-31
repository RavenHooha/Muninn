#version 450
// LCD text as Skia draws it: a coverage for each of red, green and blue
// from the atlas, the colour times it as the first colour and the
// coverage times the colour's alpha as the second, for a blend of ONE
// and ONE_MINUS_SRC1_COLOR.
layout(set = 0, binding = 0) uniform sampler2D atlas;
layout(location = 0) in vec4 v_colour;
layout(location = 1) in vec2 v_uv;
layout(location = 0, index = 0) out vec4 o;
layout(location = 0, index = 1) out vec4 cover;
void main() {
    vec3 c = texture(atlas, v_uv, -0.475).rgb;
    float a = max(c.b, max(c.g, c.r));
    o = vec4(c * v_colour.rgb, a * v_colour.a);
    cover = vec4(c * v_colour.a, a * v_colour.a);
}
