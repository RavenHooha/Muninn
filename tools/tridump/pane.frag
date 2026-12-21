#version 450
// The whole pane chrome in one blended draw: a rounded-rect SDF for
// the frame, a soft shadow from its outer falloff, a title tint above
// the strip line and a hot accent at the seam. The content region -
// inside the frame, below the title - is left transparent, so the
// separate content quad shows through it unrounded; the frame's
// corner radius keeps the content's square corners covered as long
// as the inset exceeds r * (1 - 1/sqrt(2)).
layout(location = 0) in vec2 v_local;
layout(location = 1) in vec2 v_half;
layout(location = 2) in float v_radius;
layout(location = 3) in float v_title;
layout(location = 4) in vec3 v_col;
layout(location = 5) in float v_focus;
layout(location = 0) out vec4 colour;

float rounded(vec2 p, vec2 half_px, float r) {
    vec2 q = abs(p) - (half_px - vec2(r));
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 centred = v_local - v_half;
    float d = rounded(centred, v_half - vec2(12.0), v_radius);

    // Outside the frame: only shadow, deeper when focused.
    if (d > 0.0) {
        float shade = exp(-d / 10.0) * mix(0.25, 0.45, v_focus);
        colour = vec4(0.0, 0.0, 0.0, shade);
        return;
    }

    // Inside: title strip, accent seam, or frame border. The content
    // window is transparent - the console quad lives there.
    float edge = clamp(0.5 - d, 0.0, 1.0); // antialiased rim
    vec3 c = v_col;
    if (v_local.y < v_title - 4.0) {
        c = v_col * 1.5 + vec3(0.03);               // title
    } else if (v_local.y < v_title) {
        c = mix(vec3(0.33, 0.18, 0.30),             // accent
                vec3(0.92, 0.20, 0.55), v_focus);
    } else {
        // Border band only: transparent once inside the 6px frame.
        float inner = rounded(centred, v_half - vec2(18.0),
                              max(v_radius - 6.0, 2.0));
        if (inner < 0.0) {
            colour = vec4(0.0);
            return;
        }
    }
    colour = vec4(c, edge);
}
