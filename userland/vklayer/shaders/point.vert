#version 450
// Points for the geometry shaders: point k at a place and with a layer
// and colour from a table indexed by the vertex.
layout(location = 0) flat out uint v_layer;
layout(location = 1) out vec4 v_color;
void main() {
    uint k = uint(gl_VertexIndex);
    // Four points: centred in each quadrant.
    vec2 c = vec2((k & 1u) == 0u ? -0.5 : 0.5, (k & 2u) == 0u ? -0.5 : 0.5);
    gl_Position = vec4(c, 0.25, 1.0);
    v_layer = k;
    v_color = vec4(float(40u + 10u * k) / 255.0, float(100u + k) / 255.0, 0.0, 1.0);
}
