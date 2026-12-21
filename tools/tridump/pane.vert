#version 450
// The pane chrome's one quad: position, plus everything the fragment
// needs to carve a rounded, shadowed, titled frame out of flat
// geometry. All of it rides as attributes because Muninn's pipeline
// passes no uniforms - the vertex buffer is the only mailbox.
layout(location = 0) in vec2 pos;      // NDC
layout(location = 1) in vec2 local;    // pixels within the quad
layout(location = 2) in vec2 half_px;  // the quad's half-size
layout(location = 3) in float radius;  // corner radius, pixels
layout(location = 4) in float title_h; // title strip depth, pixels
layout(location = 5) in vec3 col;      // frame colour
layout(location = 6) in float focus;   // 1 focused, 0 not

layout(location = 0) out vec2 v_local;
layout(location = 1) out vec2 v_half;
layout(location = 2) out float v_radius;
layout(location = 3) out float v_title;
layout(location = 4) out vec3 v_col;
layout(location = 5) out float v_focus;

void main() {
    gl_Position = vec4(pos, 0.0, 1.0);
    v_local = local;
    v_half = half_px;
    v_radius = radius;
    v_title = title_h;
    v_col = col;
    v_focus = focus;
}
