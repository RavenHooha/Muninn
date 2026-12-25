#version 450
#extension GL_ARB_shader_viewport_layer_array : require
// The whole target, in the layer the instance names.
layout(location = 0) flat out int v_layer;
void main() {
    vec2 p = vec2(float((gl_VertexIndex << 1) & 2), float(gl_VertexIndex & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.5, 1.0);
    gl_Layer = gl_InstanceIndex;
    v_layer = gl_InstanceIndex;
}
