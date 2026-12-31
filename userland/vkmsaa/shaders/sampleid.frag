#version 450
// Which sample this is and where it is in its pixel, as bytes: its
// number, and its place in sixteenths. Reading either makes the shader
// run once for each sample.
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(float(gl_SampleID), gl_SamplePosition.x * 16.0, gl_SamplePosition.y * 16.0, 255.0) / 255.0;
}
