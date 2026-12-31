#version 450
/* One triangle over the whole window; scene.frag does the rest. */
layout(push_constant) uniform P { float time, aspect; };
layout(location = 0) out vec2 at;
layout(location = 1) flat out float t;
void main() {
    vec2 p = vec2(gl_VertexIndex == 1 ? 3.0 : -1.0, gl_VertexIndex == 2 ? 3.0 : -1.0);
    gl_Position = vec4(p, 0.0, 1.0);
    at = vec2(p.x * aspect, -p.y);
    t = time;
}
