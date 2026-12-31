#version 450
// One sample of one pixel of a multisampled image: the pixel is the
// push constant's, the sample the column being drawn - so a strip four
// pixels wide holds a pixel's four samples, in order.
layout(set = 0, binding = 0) uniform sampler2DMS src;
layout(push_constant) uniform P { ivec4 at; } pc;
layout(location = 0) out vec4 colour;
void main() {
    colour = texelFetch(src, pc.at.xy, int(gl_FragCoord.x));
}
