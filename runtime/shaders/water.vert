#version 450

layout(location = 0) in vec3 aPosition;
layout(location = 1) in float aFlow; // 0 lakes and calm rivers, 1 streams and creeks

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

layout(location = 0) out vec3 vWorld;
layout(location = 1) out float vFog;
layout(location = 2) out float vFlow;

void main()
{
    vWorld = aPosition;
    vFlow = aFlow;
    gl_Position = viewProj * vec4(aPosition, 1.0);
    float dist = length(aPosition - cameraPos.xyz);
    vFog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
}
