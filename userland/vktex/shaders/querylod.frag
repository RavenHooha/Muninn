#version 450
// textureQueryLod with coordinates stepping a.xy texture widths a
// pixel: the level used and the level computed, each over five.
layout(set = 0, binding = 0) uniform texture2D t;
layout(set = 0, binding = 1) uniform sampler s;
layout(push_constant) uniform P { vec4 a; vec4 b; } pc;
layout(location = 0) out vec4 colour;
void main() {
    vec2 q = textureQueryLod(sampler2D(t, s), gl_FragCoord.xy * pc.a.xy);
    colour = vec4(q / 5.0, 0.0, 1.0);
}
