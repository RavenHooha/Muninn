#version 450
// Locations 0 and 2: location 2 is the second vec4 of registers.
layout(location = 0) out vec4 a;
layout(location = 2) out vec4 c;
void main() {
    a = vec4(1.0, 2.0, 3.0, 4.0);
    c = vec4(5.0, 6.0, 7.0, 8.0);
}
