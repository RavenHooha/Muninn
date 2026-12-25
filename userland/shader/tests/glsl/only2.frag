#version 450
// Location 2 alone, two components: R0 and R1.
layout(location = 2) out vec2 c;
void main() {
    c = vec2(9.0, 10.0);
}
