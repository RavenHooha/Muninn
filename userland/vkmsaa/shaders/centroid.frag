#version 450
// The same value interpolated at the centroid of what the triangle
// covers of the pixel, and at the pixel's centre. With pixel coordinates
// as the value, the first two fractions are a place inside the triangle
// even where the centre is not.
layout(location = 0) centroid in vec3 at_centroid;
layout(location = 1) in vec3 at_pixel;
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(fract(at_centroid.x), fract(at_centroid.y), fract(at_pixel.x), 1.0);
}
