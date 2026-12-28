#version 450

layout(location = 0) in vec3 aPosition; // Creation units, mesh space
layout(location = 1) in vec4 aNormal;
layout(location = 2) in vec2 aUV;
layout(location = 3) in vec4 aWeights;  // sum to 1
layout(location = 4) in vec4 aBones;    // indices into bones[] (unorm: index / 255)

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

layout(binding = 1, std140) uniform Skin {
    vec4 row0;          // the character's mesh-to-world matrix (3x4 rows)
    vec4 row1;
    vec4 row2;
    vec4 tint;
    vec4 params;        // x: alpha cutoff
    vec4 bones[240];    // 80 bones x 3 rows: mesh space -> character space, posed
};

layout(location = 0) out vec3 vTint;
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
    vec3 skinned = vec3(0.0), sn = vec3(0.0);
    for (int k = 0; k < 4; k++) {
        float w = aWeights[k];
        int b = int(aBones[k] * 255.0 + 0.5) * 3;
        skinned += w * vec3(dot(bones[b], p), dot(bones[b + 1], p), dot(bones[b + 2], p));
        sn += w * vec3(dot(bones[b].xyz, aNormal.xyz), dot(bones[b + 1].xyz, aNormal.xyz), dot(bones[b + 2].xyz, aNormal.xyz));
    }
    vec4 s = vec4(skinned, 1.0);
    vec3 world = vec3(dot(row0, s), dot(row1, s), dot(row2, s));
    vec3 n = normalize(vec3(dot(row0.xyz, sn), dot(row1.xyz, sn), dot(row2.xyz, sn)) + vec3(0.0, 1e-5, 0.0));
    gl_Position = viewProj * vec4(world, 1.0);
    float d = dot(n, sunDir.xyz);
    vec3 light = ambientColour.rgb * (0.85 + 0.15 * n.y) + sunColour.rgb * max(d, 0.0) * 0.9;
    vTint = tint.rgb * light * sunColour.w;
    vBase = tint.rgb * sunColour.w;
    vTint += vBase * vertexLights(world, n, 0.0, 0);
    float dist = length(world - cameraPos.xyz);
    vFog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
    vUV = aUV;
    vWorld = world;
    vNormal = n;
}
