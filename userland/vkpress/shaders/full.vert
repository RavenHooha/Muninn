#version 450
// One triangle over the whole target, its depth going from z.x at the
// left edge to z.y at the right.
layout(push_constant) uniform P { vec4 value; vec2 z; uint mode; float scale; } p;
void main() {
    vec2 c = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
    gl_Position = vec4(c * 2.0 - 1.0, mix(p.z.x, p.z.y, c.x), 1.0);
}
