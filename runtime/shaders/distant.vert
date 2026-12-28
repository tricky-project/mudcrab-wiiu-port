#version 450

// The rest of the landscape, coarse, out to the horizon (distant.bin).
layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec4 aNormal;
layout(location = 2) in vec4 aColour;   // land textures' colour times the LAND vertex colour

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

layout(location = 0) out vec3 vColour;
layout(location = 1) out float vFog;

void main()
{
    gl_Position = viewProj * vec4(aPosition, 1.0);
    vec3 n = normalize(aNormal.xyz);
    vec3 light = ambientColour.rgb * (0.8 + 0.2 * n.y) + sunColour.rgb * max(dot(n, sunDir.xyz), 0.0);
    vColour = aColour.rgb * light * sunColour.w;
    float dist = length(aPosition - cameraPos.xyz);
    vFog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
}
