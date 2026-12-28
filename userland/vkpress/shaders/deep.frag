#version 450
// A depth of its own for every pixel: noise in steps of 1/1024.
void main() {
    uvec2 q = uvec2(gl_FragCoord.xy);
    gl_FragDepth = float((q.x * 7u + q.y * 13u + ((q.x * q.y) >> 3)) & 1023u) / 1024.0;
}
