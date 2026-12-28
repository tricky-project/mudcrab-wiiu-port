#version 450

layout(location = 0) in vec3 aDirection; // unit vector on the sky dome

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
    vec4 upper;    // rgb: zenith colour, w: dome radius
    vec4 lower;    // rgb: colour a little above the horizon
    vec4 horizon;  // rgb: horizon colour
    vec4 sun;      // rgb: sun colour, w: sun size
    vec4 clouds;   // xy: upper cloud scroll, zw: lower cloud scroll
    vec4 cloudTint;// rgb: lit cloud colour
    vec4 night;
    vec4 masser;
    vec4 secunda;
    vec4 sunPos;
};

layout(location = 0) out vec3 vDirection;

void main()
{
    vDirection = aDirection;
    gl_Position = viewProj * vec4(cameraPos.xyz + aDirection * upper.w, 1.0);
}
