#version 450
// What the vertex fetch made of the quad's attributes, as bytes: the
// atlas coordinates (what 0), the first two shorts (1) and the last two
// (2) - each short with 32768 added, low byte then high - or the colour.
layout(push_constant) uniform P { vec2 to_clip; vec2 atlas_inv; vec4 select; uint what; } p;
layout(location = 0) in vec4 v_colour;
layout(location = 2) flat in uvec2 f_uv;
layout(location = 3) flat in ivec4 f_step;
layout(location = 0) out vec4 o;
vec4 bytes(uint a, uint b) {
    return vec4(a & 255u, a >> 8, b & 255u, b >> 8) / 255.0;
}
void main() {
    if (p.what == 0u) {
        o = bytes(f_uv.x, f_uv.y);
    } else if (p.what == 1u) {
        o = bytes(uint(f_step.x + 32768), uint(f_step.y + 32768));
    } else if (p.what == 2u) {
        o = bytes(uint(f_step.z + 32768), uint(f_step.w + 32768));
    } else {
        o = v_colour;
    }
}
