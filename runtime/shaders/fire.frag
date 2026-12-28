#version 450

layout(binding = 1, std140) uniform Fire {
    vec4 base;
    vec4 params;
};

layout(location = 0) in vec2 vUV;
layout(location = 1) in float vFade;

layout(location = 0) out vec4 fragColour;

float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }

float noise(vec2 p)
{
    vec2 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), f.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), f.x), f.y);
}

void main()
{
    float t = params.x * 1.6 + params.y * 17.0;
    float y = vUV.y;
    // Flames lick upwards: noise scrolling up, swaying more towards the tips.
    float sway = (noise(vec2(y * 2.5, t * 0.9)) - 0.5) * 0.45 * y * y;
    float x = vUV.x + sway;
    float n = noise(vec2(x * 3.0, y * 3.2 - t * 2.4)) * 0.65 + noise(vec2(x * 6.5, y * 7.0 - t * 4.0)) * 0.35;
    float width = (0.62 * pow(1.0 - y, 0.9) + 0.04) * (0.75 + 0.5 * n);
    float d = abs(x) / width;
    float flame = clamp((1.0 - d) * 1.8 - y * 0.6 + (n - 0.5) * 0.9, 0.0, 1.0);
    flame *= smoothstep(0.0, 0.05, y) * (1.0 - smoothstep(0.7, 0.95, y));
    float core = clamp((1.0 - d * 1.6) * 1.5 - y * 1.4, 0.0, 1.0);
    // params.w: what burns. 0 fire (orange), 1 frost (pale blue mist), 2 shock (white-violet,
    // crackling on and off), 3 healing (gold).
    vec3 edge = vec3(0.9, 0.22, 0.03), mid = vec3(1.0, 0.62, 0.18), hot = vec3(1.0, 0.93, 0.7), halo = vec3(1.0, 0.42, 0.1);
    if (params.w > 0.5 && params.w < 1.5) {
        edge = vec3(0.10, 0.30, 0.65); mid = vec3(0.45, 0.72, 1.0); hot = vec3(0.88, 0.96, 1.0); halo = vec3(0.3, 0.55, 1.0);
    } else if (params.w > 1.5 && params.w < 2.5) {
        edge = vec3(0.35, 0.25, 0.9); mid = vec3(0.65, 0.7, 1.0); hot = vec3(1.0, 1.0, 1.0); halo = vec3(0.5, 0.5, 1.0);
        flame *= step(0.45, noise(vec2(x * 9.0 + t * 7.0, y * 11.0 - t * 9.0)));
    } else if (params.w > 2.5) {
        edge = vec3(0.6, 0.45, 0.1); mid = vec3(1.0, 0.85, 0.4); hot = vec3(1.0, 0.98, 0.85); halo = vec3(1.0, 0.8, 0.35);
    }
    vec3 colour = edge * flame + (mid - edge) * flame * flame * flame + (hot - mid) * core * 0.8;
    colour = max(colour, vec3(0.0)) * 1.15;
    // A soft glow around the base.
    float glow = exp(-(vUV.x * vUV.x * 2.5 + (y - 0.12) * (y - 0.12) * 8.0)) * 0.18;
    colour += halo * glow;
    fragColour = vec4(colour * vFade, 1.0); // drawn additively
}
