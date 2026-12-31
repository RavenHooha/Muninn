#version 450
// A position, and the vertex's colour handed on twice - at two
// locations, so a pixel shader can take the same value interpolated two
// ways. VKMSAA gives it pixel coordinates as the colour: what arrives is
// where in the target it was interpolated.
layout(location = 0) in vec3 pos;
layout(location = 1) in vec3 col;
layout(location = 0) out vec3 first;
layout(location = 1) out vec3 second;
void main() {
    gl_Position = vec4(pos, 1.0);
    first = col;
    second = col;
}
