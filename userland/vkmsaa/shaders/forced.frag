#version 450
// A shader that knows nothing of samples but the mask of those it
// covers: where its plain input was interpolated (pixel coordinates in,
// their fractions out) and that mask as a byte. What it writes for each
// sample depends only on how often the pipeline runs it.
layout(location = 0) in vec3 where;
layout(location = 0) out vec4 colour;
void main() {
    colour = vec4(fract(where.x), fract(where.y), float(gl_SampleMaskIn[0]) / 255.0, 1.0);
}
