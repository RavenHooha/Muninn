#version 450
// Each 32x32 quadrant its own palette entry, read from a storage buffer.
layout(set = 0, binding = 0, std430) readonly buffer Palette { vec4 colours[4]; uint pick; } pal;
layout(location = 0) out vec4 colour;
void main() {
    uint q = uint(gl_FragCoord.x) / 32u + 2u * (uint(gl_FragCoord.y) / 32u);
    colour = pal.colours[q ^ pal.pick];
}
