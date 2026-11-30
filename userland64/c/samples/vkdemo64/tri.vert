#version 450
// VKDEMO64's vertex shader: a triangle from gl_VertexIndex, turned by the
// push constant's angle (radians) and squeezed by the window's aspect.
layout(push_constant) uniform Push { float angle; float aspect; } pc;
layout(location = 0) out vec3 color;
void main() {
    vec2 p[3] = vec2[](vec2(0.0, -0.7), vec2(0.6, 0.45), vec2(-0.6, 0.45));
    vec3 c[3] = vec3[](vec3(1.0, 0.2, 0.2), vec3(0.2, 1.0, 0.2), vec3(0.2, 0.4, 1.0));
    float s = sin(pc.angle), k = cos(pc.angle);
    vec2 v = p[gl_VertexIndex];
    gl_Position = vec4((k * v.x - s * v.y) / pc.aspect, s * v.x + k * v.y, 0.0, 1.0);
    color = c[gl_VertexIndex];
}
