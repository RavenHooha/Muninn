#version 450
// Small whole numbers by pixel, times a scale: flat (mode 0, `value`),
// noise that nothing compresses (1), 32-pixel steps (2), or the noise
// with `value` added, another for every slice (3).
layout(push_constant) uniform P { vec4 value; vec2 z; uint mode; float scale; } p;
layout(location = 0) out vec4 colour;
void main() {
    uvec2 q = uvec2(gl_FragCoord.xy);
    vec4 n = p.value;
    if (p.mode == 1u)
        n = vec4((q.x * uvec4(3, 5, 7, 9) + q.y * uvec4(11, 13, 17, 19) + uvec4((q.x * q.y) >> 3)) & 31u);
    if (p.mode == 2u)
        n = vec4(uvec4(q.x >> 5, q.y >> 5, (q.x + q.y) >> 6, 7) & 31u);
    if (p.mode == 3u)
        n = vec4((uvec4(p.value) + q.x * uvec4(3, 5, 7, 9) + q.y * uvec4(11, 13, 17, 19)
                  + uvec4((q.x * q.y) >> 3)) & 31u);
    colour = n * p.scale;
}
