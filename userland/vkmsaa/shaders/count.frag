#version 450
// What a multisampled image says of itself: its sample count, and its
// size in pixels - each as a byte of the colour written.
layout(set = 0, binding = 0) uniform sampler2DMS src;
layout(location = 0) out vec4 colour;
void main() {
    ivec2 size = textureSize(src);
    colour = vec4(float(textureSamples(src)), float(size.x), float(size.y), 255.0) / 255.0;
}
