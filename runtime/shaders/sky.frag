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

layout(binding = 1, std140) uniform Sky {
    vec4 upper;
    vec4 lower;
    vec4 horizon;
    vec4 sun;
    vec4 clouds;
    vec4 cloudTint;
    vec4 night;
    vec4 masser;
    vec4 secunda;
    vec4 sunPos;
};

layout(binding = 0) uniform sampler2D uCloudsUpper;
layout(binding = 1) uniform sampler2D uCloudsLower;
layout(binding = 2) uniform sampler2D uSun;
layout(binding = 3) uniform sampler2D uStars;
layout(binding = 4) uniform sampler2D uMasser;
layout(binding = 5) uniform sampler2D uSecunda;

// A textured disc facing the viewer at direction `at` with angular size `size`.
vec4 disc(sampler2D tex, vec3 d, vec3 at, float size)
{
    vec3 right = normalize(cross(at, vec3(0.0, 1.0, 0.0)) + vec3(1e-4, 0.0, 0.0));
    vec3 up = cross(right, at);
    vec2 uv = vec2(dot(d, right), dot(d, up)) / size + 0.5;
    vec4 c = textureLod(tex, clamp(uv, 0.0, 1.0), 0.0);
    float inside = step(0.0, dot(d, at)) * step(0.0, uv.x) * step(uv.x, 1.0) * step(0.0, uv.y) * step(uv.y, 1.0);
    return c * inside;
}

layout(location = 0) in vec3 vDirection;

layout(location = 0) out vec4 fragColour;

void main()
{
    vec3 d = normalize(vDirection);
    float h = d.y;

    // Skyrim's three-band gradient: horizon, a lower sky band, and the zenith.
    vec3 colour = mix(horizon.rgb, lower.rgb, clamp(h / 0.25, 0.0, 1.0));
    colour = mix(colour, upper.rgb, clamp((h - 0.25) / 0.75, 0.0, 1.0));

    // Every texture is read on every pixel (outside any branch): the GPU picks each texture's
    // detail level from neighbouring pixels, and a read skipped by some of them picks wrongly,
    // drawing dark seams along triangle edges and the horizon.
    float up = max(h, 0.0);
    vec2 starUV = d.xz / (up + 0.35) * 1.4;
    vec3 stars = texture(uStars, starUV).rgb;
    vec2 plane = d.xz / (up + 0.12);
    vec4 low = texture(uCloudsLower, plane * 0.16 + clouds.zw);
    vec4 high = texture(uCloudsUpper, plane * 0.30 + clouds.xy);
    float above = step(0.0, h);

    // Stars, then the moons, then the sun: they show through the gaps in the clouds.
    float twinkle = 0.8 + 0.2 * sin(night.y * 3.0 + starUV.x * 91.0 + starUV.y * 57.0);
    colour += stars * night.x * twinkle * smoothstep(0.0, 0.15, h) * above;
    vec4 m = disc(uMasser, d, normalize(masser.xyz), masser.w);
    colour = mix(colour, m.rgb * (0.35 + 0.65 * night.x), m.a * smoothstep(-0.05, 0.05, masser.y));
    vec4 sc = disc(uSecunda, d, normalize(secunda.xyz), secunda.w);
    colour = mix(colour, sc.rgb * (0.35 + 0.65 * night.x), sc.a * smoothstep(-0.05, 0.05, secunda.y));
    vec4 sd = disc(uSun, d, normalize(sunPos.xyz), sun.w);
    colour += sd.rgb * sd.a * sun.rgb * (1.0 - night.x);

    // Two cloud layers projected onto a flat ceiling, fading out towards the horizon.
    float fade = smoothstep(0.0, 0.25, h) * above;
    colour = mix(colour, high.rgb * cloudTint.rgb, high.a * fade * 0.8 * cloudTint.a);
    colour = mix(colour, low.rgb * cloudTint.rgb, low.a * fade * cloudTint.a);
    fragColour = vec4(colour, 1.0);
}
