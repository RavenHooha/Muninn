#version 450
// Two targets naming the layer: a colour and an integer.
layout(location = 0) flat in int v_layer;
layout(location = 0) out vec4 o0;
layout(location = 1) out uint o1;
void main() {
    o0 = vec4(float(16 + v_layer) / 255.0, float(32 + v_layer) / 255.0, 200.0 / 255.0, 1.0);
    o1 = uint(1000 + v_layer);
}
