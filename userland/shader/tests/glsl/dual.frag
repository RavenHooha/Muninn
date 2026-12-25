#version 450
// A dual-source blend: location 0's two colours.
layout(location = 0, index = 0) out vec4 src0;
layout(location = 0, index = 1) out vec4 src1;
void main() {
    src0 = vec4(0.5, 0.25, 1.0, 0.75);
    src1 = vec4(0.125, 1.0, 0.5, 0.0);
}
