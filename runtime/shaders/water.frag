#version 450

layout(binding = 0, std140) uniform Frame {
    mat4 viewProj;
    vec4 cameraPos;     // xyz: camera position
    vec4 sunDir;        // xyz: direction towards the sun (or the moon at night)
    vec4 fogColour;     // rgb: fog/sky colour
    vec4 fogRange;      // x: fog start, y: fog end, z: 1 to disable fog, w: land texture repeats per unit
    vec4 sunColour;     // rgb: sunlight (moonlight) colour for the weather and time, w: exposure
    vec4 ambientColour; // rgb: ambient colour, w: number of point lights in use
    vec4 lightPos[8];   // xyz: position, w: radius (render units)
    vec4 lightColour[8];// rgb: colour
};

layout(binding = 1, std140) uniform Water {
    vec4 deep;      // rgb: colour looking straight down, a: opacity there
    vec4 sky;       // rgb: colour reflected at grazing angles
    vec4 scroll;    // xy, zw: offsets of the two ripple layers (they drift in different directions)
    vec4 params;    // x: ripple scale (per unit), y: ripple strength, z: 1 = top-down map, w: seconds
};

layout(binding = 0) uniform sampler2D uRipples; // Skyrim's water normal map

layout(location = 0) in vec3 vWorld;
layout(location = 1) in float vFog;
layout(location = 2) in float vFlow;

layout(location = 0) out vec4 fragColour;

void main()
{
    vec2 uv = vWorld.xz * params.x;
    // Streams rush: their ripples race along, stretched, and break up faster.
    float t = params.w;
    vec2 rush = vFlow * vec2(t * 0.21, t * 0.33);
    vec3 a = texture(uRipples, uv + scroll.xy + rush).rgb * 2.0 - 1.0;
    vec3 b = texture(uRipples, uv * 1.7 + scroll.zw - rush * 0.7).rgb * 2.0 - 1.0;
    vec3 c = texture(uRipples, uv * 3.1 + vec2(-t * 0.031, t * 0.024) + rush * 1.3).rgb * 2.0 - 1.0;
    float strength = params.y * (1.0 + vFlow * 0.8) * (0.85 + 0.15 * sin(t * 0.7 + vWorld.x * 0.05));
    vec2 tilt = (a.xy + b.xy + c.xy * 0.6) * strength * step(0.0, a.z); // a missing texture leaves it flat
    vec3 n = normalize(vec3(tilt.x, 1.0, tilt.y));

    vec3 v = normalize(cameraPos.xyz - vWorld);
    float facing = max(dot(n, v), 0.0);
    float fresnel = mix(0.04, 1.0, pow(1.0 - facing, 5.0));
    if (params.z > 0.5) fresnel = 0.1;
    vec3 colour = mix(deep.rgb * (ambientColour.rgb + sunColour.rgb * 0.5), sky.rgb, fresnel);
    // The sun's glitter on the ripples.
    vec3 h = normalize(v + sunDir.xyz);
    colour += sunColour.rgb * pow(max(dot(n, h), 0.0), 160.0) * 1.8;
    // White water where streams run fast.
    colour = mix(colour, vec3(0.85, 0.9, 0.92), vFlow * clamp(c.x * c.y * 3.0 + 0.1, 0.0, 0.35));
    float alpha = mix(deep.a, 1.0, fresnel);
    fragColour = vec4(mix(colour, fogColour.rgb, vFog), mix(alpha, 1.0, vFog));
}
