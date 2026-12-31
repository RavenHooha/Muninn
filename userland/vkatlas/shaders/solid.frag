#version 450
// The quad's colour and nothing else: what a mask is drawn with.
layout(location = 0) in vec4 v_colour;
layout(location = 0) out vec4 o;
void main() {
    o = v_colour;
}
