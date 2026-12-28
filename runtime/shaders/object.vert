#version 450

layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec4 aNormal;
layout(location = 2) in vec4 aColour;
layout(location = 3) in vec2 aUV;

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

layout(binding = 1, std140) uniform Object {
    vec4 row0;        // world matrix rows (3x4)
    vec4 row1;
    vec4 row2;
    vec4 tint;        // material colour factor
    vec4 params;      // x: alpha cutoff (0 = opaque), y: 1 = double-sided (foliage),
                      // z: 0 lit, 1 lit + faded by vertex alpha, 2 unlit effect, 3 additive effect,
                      // w: UV drift (flowing water, foam, smoke)
    vec4 wave;        // x: seconds, y: how far cloth sways (render units), z: 1 for cloth
};

layout(location = 0) out vec4 vTint;
layout(location = 1) out float vFog;
layout(location = 2) out vec2 vUV;
layout(location = 3) out vec3 vWorld;
layout(location = 4) out vec3 vNormal;
layout(location = 5) out vec3 vBase;


// Round 20's lighting: the nearest light is shaded per pixel (in the fragment shader); the
// others are worked out here, once per vertex, which costs a fraction of doing every light
// for every pixel. `first` is the first light done here (0: all of them, for people).
vec3 vertexLights(vec3 p, vec3 n, float twoSided, int first)
{
    vec3 sum = vec3(0.0);
    int count = int(ambientColour.w + 0.5);
    for (int i = 0; i < 8; i++) {
        if (i >= count) break;
        if (i < first) continue;
        vec3 d = lightPos[i].xyz - p;
        float dist = length(d);
        float att = clamp(1.0 - dist / lightPos[i].w, 0.0, 1.0);
        att *= att;
        float ndl = dot(n, d / max(dist, 0.001));
        ndl = twoSided > 0.5 ? abs(ndl) : max(ndl, 0.0);
        sum += lightColour[i].rgb * att * (0.3 + 0.7 * ndl);
    }
    return sum;
}

void main()
{
    vec4 p = vec4(aPosition, 1.0);
    vec3 world = vec3(dot(row0, p), dot(row1, p), dot(row2, p));
    vec3 n = normalize(vec3(dot(row0.xyz, aNormal.xyz), dot(row1.xyz, aNormal.xyz), dot(row2.xyz, aNormal.xyz)));
    if (wave.z > 0.5) {
        // Banners and flags: cloth sways in the wind, more the further it hangs from where it is
        // held (aNormal.w: 0 at the top edge, 1 at the hem).
        float w = max(aNormal.w, 0.0);
        float phase = wave.x * 2.3 + world.x * 0.35 + world.z * 0.27 + w * 2.6;
        float flap = sin(phase) * 0.7 + sin(phase * 2.1 + 1.3) * 0.3;
        world += n * (flap * wave.y * w * w);
        world.y += abs(flap) * wave.y * 0.15 * w * w; // and lifts a little as it billows
    }
    // Effects (foam, spray, mist) sit on the water: nudged a little towards the eye, so the
    // water (which keeps its depth) never hides foam modelled at its surface.
    if (params.z > 1.5) world += normalize(cameraPos.xyz - world) * 0.05;
    gl_Position = viewProj * vec4(world, 1.0);
    // Solid shapes are lit on the side facing the sun only, so rocks and walls get shaded sides.
    // Double-sided foliage (leaves, grass) is lit from either side, as sunlight shines through.
    float d = dot(n, sunDir.xyz);
    float direct = params.y > 0.5 ? abs(d) : max(d, 0.0);
    vec3 light = ambientColour.rgb * (0.8 + 0.2 * n.y) + sunColour.rgb * direct;
    // Skyrim's effect shaders are not lit by the sun: they carry their own brightness.
    if (params.z > 1.5) light = vec3(1.0);
    float alpha = params.z > 0.5 ? aColour.a * tint.a : 1.0;
    vTint = vec4(aColour.rgb * tint.rgb * light * (params.z > 1.5 ? 1.0 : sunColour.w), alpha);
    float dist = length(world - cameraPos.xyz);
    vFog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
    vUV = aUV - vec2(0.0, params.w); // flowing water runs down its texture
    vWorld = world;
    vNormal = n;
    vBase = params.z > 1.5 ? vec3(0.0) : aColour.rgb * tint.rgb * sunColour.w; // effects are unlit
    vTint.rgb += vBase * vertexLights(world, n, params.y, 1);
}
