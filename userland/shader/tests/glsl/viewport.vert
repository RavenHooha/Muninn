#version 450
#extension GL_ARB_shader_viewport_layer_array : require
// The layer and the viewport index from a vertex shader, beside a flat
// output - the header bits and the one-word stores at 0x64 and 0x68
// (tests/layers.rs; the driver does not report shaderOutputViewportIndex
// while it programs one viewport, so this one is checked on the host).
layout(push_constant) uniform Push { uint base; uint mode; } pc;
layout(location = 0) flat out uint v_layer;
void main() {
    vec2 p = vec2(float((gl_VertexIndex & 2) * 2) - 1.0, float((gl_VertexIndex & 1) * 4) - 1.0);
    gl_Position = vec4(p, 0.5, 1.0);
    uint layer = pc.base + uint(gl_InstanceIndex);
    gl_Layer = int(layer);
    gl_ViewportIndex = int(pc.mode);
    v_layer = layer;
}
