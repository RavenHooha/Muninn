#version 450
// The solid-colour fragment shader. Pure red: exact in UNORM8, so
// every readback - here and in Muninn - compares whole words.
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(1.0, 0.0, 0.0, 1.0);
}
