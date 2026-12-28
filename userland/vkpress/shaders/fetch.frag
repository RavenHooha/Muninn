#version 450
// The same pixel of another image, colour or depth.
layout(set = 0, binding = 0) uniform sampler2D from;
layout(location = 0) out vec4 colour;
void main() {
    colour = texelFetch(from, ivec2(gl_FragCoord.xy), 0);
}
