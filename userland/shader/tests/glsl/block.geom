#version 450
layout(points) in;
layout(points, max_vertices = 1) out;
layout(location = 0) in VS_OUT { vec4 color; } gs_in[];
layout(location = 0) out vec4 c;
void main() { c = gs_in[0].color; gl_Position = vec4(0.0); EmitVertex(); }
