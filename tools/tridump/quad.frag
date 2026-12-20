#version 450
// The sampling fragment shader - the one the compositor is made of.
layout(set = 0, binding = 0) uniform sampler2D tex;
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 colour;
void main() {
    colour = texture(tex, v_uv);
}
