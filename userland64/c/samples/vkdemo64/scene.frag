#version 450
/* A scene found by marching rays through distances: a ring and spheres
 * over a tiled floor at dusk, with soft shadows and three reflections. */
layout(location = 0) in vec2 at;
layout(location = 1) flat in float t;
layout(location = 0) out vec4 color;

const vec3 sun = normalize(vec3(-0.55, 0.42, 0.35));

vec2 nearer(vec2 a, vec2 b) { return a.x < b.x ? a : b; }

/* Distance to the nearest thing, and which it is. */
vec2 scene(vec3 p) {
    vec2 d = vec2(p.y, 0.0);
    vec3 q = p - vec3(0.0, 1.25, 0.0);
    float c = cos(0.6 + t * 0.5), s = sin(0.6 + t * 0.5);
    q.xz = mat2(c, -s, s, c) * q.xz;
    d = nearer(d, vec2(length(vec2(length(q.xy) - 1.0, q.z)) - 0.2, 1.0));
    d = nearer(d, vec2(length(p - vec3(0.0, 1.25, 0.0)) - 0.5, 2.0));
    for (int i = 0; i < 7; i++) {
        float a = float(i) * 0.8976 + t * 0.25;
        d = nearer(d, vec2(length(p - vec3(2.5 * cos(a), 0.38, 2.5 * sin(a))) - 0.38, 3.0 + float(i)));
    }
    return d;
}

vec3 normal(vec3 p) {
    vec2 e = vec2(0.0008, 0.0);
    return normalize(vec3(scene(p + e.xyy).x - scene(p - e.xyy).x, scene(p + e.yxy).x - scene(p - e.yxy).x,
                          scene(p + e.yyx).x - scene(p - e.yyx).x));
}

vec2 march(vec3 o, vec3 d) {
    float far = 0.02;
    for (int i = 0; i < 160 && far < 40.0; i++) {
        vec2 h = scene(o + d * far);
        if (h.x < 0.0006 * far)
            return vec2(far, h.y);
        far += h.x;
    }
    return vec2(-1.0);
}

float shadow(vec3 o) {
    float light = 1.0, far = 0.03;
    for (int i = 0; i < 64 && far < 12.0; i++) {
        float h = scene(o + sun * far).x;
        light = min(light, 14.0 * h / far);
        if (light < 0.004)
            return 0.0;
        far += clamp(h, 0.02, 0.4);
    }
    return light;
}

float open_sky(vec3 p, vec3 n) {
    float shut = 0.0, part = 1.0;
    for (int i = 1; i <= 5; i++) {
        float h = 0.09 * float(i);
        shut += (h - scene(p + n * h).x) * part;
        part *= 0.7;
    }
    return clamp(1.0 - 1.3 * shut, 0.0, 1.0);
}

vec3 sky(vec3 d) {
    float up = max(d.y, 0.0);
    vec3 c = mix(vec3(1.0, 0.52, 0.26), vec3(0.10, 0.17, 0.42), pow(up, 0.45));
    float s = max(dot(d, sun), 0.0);
    return c + vec3(1.0, 0.6, 0.3) * (0.35 * pow(s, 12.0) + 6.0 * pow(s, 900.0));
}

vec3 paint(float what, vec3 p, out float shine) {
    shine = 0.25;
    if (what < 0.5) {
        vec2 q = abs(fract(p.xz * 0.5) - 0.5) - 0.25;
        float edge = 0.004 * (1.0 + length(p));
        return mix(vec3(0.07, 0.08, 0.11), vec3(0.72, 0.70, 0.66), smoothstep(-edge, edge, -sign(q.x * q.y) * min(abs(q.x), abs(q.y))));
    }
    if (what < 1.5) {
        shine = 0.55;
        return vec3(0.95, 0.62, 0.18);
    }
    if (what < 2.5) {
        shine = 0.85;
        return vec3(0.9);
    }
    return 0.5 + 0.45 * cos(6.2832 * (what - 3.0) / 7.0 + vec3(0.0, 2.1, 4.2));
}

vec3 look(vec3 o, vec3 d) {
    vec3 sum = vec3(0.0), part = vec3(1.0);
    for (int bounce = 0; bounce < 4; bounce++) {
        vec2 hit = march(o, d);
        if (hit.x < 0.0)
            return sum + part * sky(d);
        vec3 p = o + d * hit.x, n = normal(p);
        float shine;
        vec3 c = paint(hit.y, p, shine);
        float lit = max(dot(n, sun), 0.0);
        if (lit > 0.0)
            lit *= shadow(p + n * 0.003);
        vec3 light = lit * vec3(2.6, 1.9, 1.3) + open_sky(p, n) * (0.35 + 0.25 * n.y) * vec3(0.55, 0.65, 1.0);
        vec3 half_way = normalize(sun - d);
        vec3 seen = c * light + lit * pow(max(dot(n, half_way), 0.0), 90.0) * vec3(2.5, 2.0, 1.5);
        float haze = 1.0 - exp(-0.0009 * hit.x * hit.x * hit.x * 0.12);
        float mirror = shine * mix(0.35, 1.0, pow(1.0 - max(dot(n, -d), 0.0), 4.0)) + (shine > 0.8 ? 0.5 : 0.0);
        mirror = min(mirror, 0.92);
        sum += part * mix(seen * (1.0 - mirror), sky(d), haze);
        part *= mirror * (1.0 - haze) * (hit.y > 0.5 ? mix(vec3(1.0), c, 0.6) : vec3(1.0));
        o = p + n * 0.004;
        d = reflect(d, n);
    }
    return sum;
}

void main() {
    vec3 eye = vec3(3.6, 2.15, -4.9), to = vec3(0.0, 0.85, 0.0);
    vec3 z = normalize(to - eye), x = normalize(cross(vec3(0.0, 1.0, 0.0), z)), y = cross(z, x);
    vec2 pel = vec2(dFdx(at.x), dFdy(at.y));
    vec3 sum = vec3(0.0);
    for (int i = 0; i < 4; i++) {
        vec2 a = at + pel * (vec2(i & 1, i >> 1) * 0.5 - 0.25);
        sum += look(eye, normalize(a.x * x + a.y * y + 1.9 * z));
    }
    vec3 c = sum * 0.25;
    c = (c * (2.51 * c + 0.03)) / (c * (2.43 * c + 0.59) + 0.14);
    color = vec4(pow(clamp(c, 0.0, 1.0), vec3(1.0 / 2.2)), 1.0);
}
