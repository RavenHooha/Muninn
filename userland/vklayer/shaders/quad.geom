#version 450
// Each point to a 2x2-pixel quad in the layer the point names; two
// invocations, at opposite corners of the point's quadrant, the second's
// blue raised - straight-line code, four emits.
layout(points, invocations = 2) in;
layout(triangle_strip, max_vertices = 4) out;
layout(location = 0) flat in uint v_layer[];
layout(location = 1) in vec4 v_color[];
layout(location = 0) out vec4 g_color;
void main() {
    vec4 c = gl_in[0].gl_Position;
    float s = 0.25;
    vec2 o = gl_InvocationID == 0 ? vec2(-0.25, -0.25) : vec2(0.25, 0.25);
    vec4 col = v_color[0];
    col.b = float(60 + 100 * gl_InvocationID) / 255.0;
    gl_Layer = int(v_layer[0]);
    g_color = col; gl_Position = vec4(c.xy + o + vec2(-s, -s), c.z, 1.0); EmitVertex();
    gl_Layer = int(v_layer[0]);
    g_color = col; gl_Position = vec4(c.xy + o + vec2( s, -s), c.z, 1.0); EmitVertex();
    gl_Layer = int(v_layer[0]);
    g_color = col; gl_Position = vec4(c.xy + o + vec2(-s,  s), c.z, 1.0); EmitVertex();
    gl_Layer = int(v_layer[0]);
    g_color = col; gl_Position = vec4(c.xy + o + vec2( s,  s), c.z, 1.0); EmitVertex();
    EndPrimitive();
}
