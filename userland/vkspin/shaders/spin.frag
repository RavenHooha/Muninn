#version 450
// The texture, tinted by a colour from the same uniform buffer.
layout(set = 0, binding = 0) uniform sampler2D tex;
layout(set = 0, binding = 1) uniform Square {
    mat4 transform;
    vec4 tint;
} square;
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 colour;
void main() {
    colour = texture(tex, v_uv) * square.tint;
}
