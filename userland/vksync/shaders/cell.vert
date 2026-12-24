#version 450
#extension GL_ARB_shader_draw_parameters : require
// One 8x8 cell of a 64x64 target per instance: vertex v & 7 is the
// corner (0-5, two triangles), v >> 3 the column, the instance the row.
// The colour carries the draw index: red (index + 1) / 4, green 1.
layout(location = 0) flat out vec4 colour;
void main() {
    int v = gl_VertexIndex;
    int corner = v & 7;
    int column = v >> 3;
    int row = gl_InstanceIndex;
    float cx = (corner == 1 || corner == 3 || corner == 4) ? 1.0 : 0.0;
    float cy = (corner == 2 || corner == 4 || corner == 5) ? 1.0 : 0.0;
    vec2 px = (vec2(float(column), float(row)) + vec2(cx, cy)) * 8.0;
    gl_Position = vec4(px / 32.0 - 1.0, 0.0, 1.0);
    colour = vec4(float(gl_DrawIDARB + 1) / 4.0, 1.0, 0.0, 1.0);
}
