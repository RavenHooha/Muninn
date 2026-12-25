#version 450
// Location 1 and location 0 index 1 are both target 1.
layout(location = 0, index = 0) out vec4 src0;
layout(location = 0, index = 1) out vec4 src1;
layout(location = 1) out vec4 other;
void main() {
    src0 = vec4(1.0);
    src1 = vec4(2.0);
    other = vec4(3.0);
}
