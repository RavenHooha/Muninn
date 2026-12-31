#version 450
// The same value interpolated at the sample and at the pixel. With pixel
// coordinates as the value, the fraction of the first is the sample's
// place in its pixel and of the second a half. The `sample` input makes
// the shader run once for each sample.
layout(location = 0) sample in vec3 at_sample;
layout(location = 1) in vec3 at_pixel;
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(fract(at_sample.x), fract(at_pixel.x), fract(at_sample.y), 1.0);
}
