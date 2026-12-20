#version 450
// The solid-colour fragment shader. Orange, exact in UNORM8 except
// green, which the readback accepts within rounding.
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(1.0, 0.5, 0.0, 1.0);
}
