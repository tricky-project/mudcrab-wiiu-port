#version 450

layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec4 aNormal;
layout(location = 2) in vec4 aColour;   // LAND vertex colour
layout(location = 3) in vec4 aWeights;  // blend weights of the four layers below
layout(location = 4) in vec4 aLayers;   // texture array layers / 255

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

layout(location = 0) out vec3 vTint;
layout(location = 1) out float vFog;
layout(location = 2) out vec2 vUV;
layout(location = 3) out vec4 vWeights;
layout(location = 4) out vec4 vLayers;
layout(location = 5) out vec3 vWorld;
layout(location = 6) out vec3 vNormal;
layout(location = 7) out vec3 vBase;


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
    gl_Position = viewProj * vec4(aPosition, 1.0);
    vec3 n = normalize(aNormal.xyz);
    // Skyrim-style lighting: the weather's ambient (a little darker facing down) plus sunlight
    // on the faces turned towards the sun. Slopes facing away fall into shade.
    vec3 light = ambientColour.rgb * (0.8 + 0.2 * n.y) + sunColour.rgb * max(dot(n, sunDir.xyz), 0.0);
    vTint = aColour.rgb * light * sunColour.w;
    float dist = length(aPosition - cameraPos.xyz);
    vFog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
    vUV = vec2(aPosition.x, -aPosition.z) * fogRange.w;
    vWeights = aWeights;
    vLayers = floor(aLayers * 255.0 + 0.5);
    vWorld = aPosition;
    vNormal = n;
    vBase = aColour.rgb * sunColour.w;
    vTint += vBase * vertexLights(aPosition, n, 0.0, 1);
}
