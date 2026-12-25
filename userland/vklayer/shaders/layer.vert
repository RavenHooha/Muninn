#version 450
#extension GL_ARB_shader_viewport_layer_array : require
// A full-screen triangle per instance, sent to layer base + instance:
// the layer written by the vertex shader (shaderOutputLayer). The
// colour says which layer the vertex shader meant (plus 8 per mode, so
// two draws into one layer differ), flat.
layout(push_constant) uniform Push { uint base; uint mode; } pc;
layout(location = 0) flat out uint v_layer;
void main() {
    vec2 p = vec2(float((gl_VertexIndex & 2) * 2) - 1.0, float((gl_VertexIndex & 1) * 4) - 1.0);
    gl_Position = vec4(p, 0.5, 1.0);
    uint layer = pc.base + uint(gl_InstanceIndex);
    gl_Layer = int(layer);
    gl_ViewportIndex = 0;
    v_layer = layer + 8u * pc.mode;
}
