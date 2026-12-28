#version 450

layout(location = 0) in vec2 aCorner; // x: -1..1 across, y: 0..1 up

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

layout(binding = 1, std140) uniform Fire {
    vec4 base;    // xyz: base of the flames, w: height
    vec4 params;  // x: time, y: seed, z: fade (0..1)
};

layout(location = 0) out vec2 vUV;
layout(location = 1) out float vFade;

void main()
{
    // A card that turns about the vertical to face the camera, a little wider than the flames
    // so there is room for the glow around them.
    vec3 toCam = cameraPos.xyz - base.xyz;
    vec3 right = normalize(vec3(toCam.z, 0.0, -toCam.x) + vec3(1e-4, 0.0, 0.0));
    float h = base.w;
    vec3 world = base.xyz + right * aCorner.x * h * 0.55 + vec3(0.0, aCorner.y * h * 1.15 - h * 0.08, 0.0);
    gl_Position = viewProj * vec4(world, 1.0);
    vUV = aCorner;
    float dist = length(world - cameraPos.xyz);
    float fog = (1.0 - fogRange.z) * clamp((dist - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
    vFade = params.z * (1.0 - fog);
}
