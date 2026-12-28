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

layout(binding = 1, std140) uniform Skin {
    vec4 row0;
    vec4 row1;
    vec4 row2;
    vec4 tint;
    vec4 params;
    vec4 bones[240];
};

layout(binding = 0) uniform sampler2D uDiffuse;

layout(location = 0) in vec3 vTint;
layout(location = 1) in float vFog;
layout(location = 2) in vec2 vUV;
layout(location = 3) in vec3 vWorld;
layout(location = 4) in vec3 vNormal;
layout(location = 5) in vec3 vBase;

layout(location = 0) out vec4 fragColour;


void main()
{
    vec4 texel = texture(uDiffuse, vUV);
    if (texel.a < params.x)
        discard;
    if (params.y > 0.5) {
        // The person's own colour (params.z = r * 65536 + g * 256 + b).
        float code = params.z;
        vec3 c = vec3(floor(code / 65536.0), mod(floor(code / 256.0), 256.0), mod(code, 256.0)) / 255.0;
        // Skin: the race's texture times the person's skin tone (a little lifted, as Skyrim's
        // textures are drawn for it); hair: times its colour.
        float gain = params.y > 1.5 ? 1.15 : 1.0;
        texel.rgb = min(texel.rgb * c * gain, vec3(1.0));
    }
    vec3 colour = texel.rgb * vTint; // the lights are worked out per vertex for people
    fragColour = vec4(mix(colour, fogColour.rgb, vFog), 1.0);
}
