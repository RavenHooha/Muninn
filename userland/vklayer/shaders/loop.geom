#version 450
// A pass-through in a loop - the vertex index a loop variable, so the
// input handles come from a value - sending primitive n to layer n + 1.
layout(triangles) in;
layout(triangle_strip, max_vertices = 3) out;
layout(location = 0) in vec4 v_color[];
layout(location = 0) out vec4 g_color;
void main() {
    for (int i = 0; i < gl_in.length(); i++) {
        gl_Position = gl_in[i].gl_Position;
        g_color = v_color[i] + vec4(float(gl_PrimitiveIDIn * 7 + 3) / 255.0, 0.0, 0.0, 0.0);
        gl_Layer = gl_PrimitiveIDIn + 1;
        EmitVertex();
    }
    EndPrimitive();
}
