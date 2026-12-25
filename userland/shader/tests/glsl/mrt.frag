#version 450
// Four targets of four kinds, each a different constant.
layout(location = 0) out vec4 a;
layout(location = 1) out vec4 b;
layout(location = 2) out vec3 c;
layout(location = 3) out uint d;
void main() {
    a = vec4(0.25, 0.5, 0.75, 1.0);
    b = vec4(-1.5, 2.0, 0.125, 8.0);
    c = vec3(3.0, 0.5, 0.0625);
    d = 0xdeadbeefu;
}
