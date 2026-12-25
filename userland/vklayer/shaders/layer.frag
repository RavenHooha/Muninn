#version 450
// The colour of a pixel: red from the layer the vertex shader passed,
// green from gl_Layer as the pixel shader reads it, blue and alpha fixed.
// Both must name the layer the pixel landed in.
layout(location = 0) flat in uint v_layer;
layout(location = 0) out vec4 o;
void main() {
    o = vec4(float(v_layer + 16u) / 255.0, float(uint(gl_Layer) + 32u) / 255.0, 200.0 / 255.0, 1.0);
}
