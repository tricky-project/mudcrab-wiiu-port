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

layout(binding = 1, std140) uniform Object {
    vec4 row0;
    vec4 row1;
    vec4 row2;
    vec4 tint;
    vec4 params;
    vec4 wave;        // x: seconds, y: how far cloth sways (render units), z: 1 for cloth, w: 1 falloff
};

layout(binding = 0) uniform sampler2D uDiffuse;

layout(location = 0) in vec4 vTint;
layout(location = 1) in float vFog;
layout(location = 2) in vec2 vUV;
layout(location = 3) in vec3 vWorld;
layout(location = 4) in vec3 vNormal;
layout(location = 5) in vec3 vBase;

layout(location = 0) out vec4 fragColour;

// The nearest of Skyrim's placed lights (torch, brazier, candle, fire), per pixel; the rest
// are lit per vertex (the vertex shader's vertexLights).
vec3 pointLights(vec3 p, vec3 n, float twoSided)
{
    if (ambientColour.w < 0.5)
        return vec3(0.0);
    vec3 d = lightPos[0].xyz - p;
    float dist = length(d);
    float att = clamp(1.0 - dist / lightPos[0].w, 0.0, 1.0);
    att *= att;
    float ndl = dot(n, d / max(dist, 0.001));
    ndl = twoSided > 0.5 ? abs(ndl) : max(ndl, 0.0);
    return lightColour[0].rgb * att * (0.3 + 0.7 * ndl);
}


void main()
{
    vec4 texel = texture(uDiffuse, vUV);
    float alpha = texel.a * vTint.a;
    if (wave.w > 0.5) {
        // Skyrim's falloff: mist and foam thin out where they turn edge-on to the eye.
        float facing = abs(dot(normalize(vNormal), normalize(cameraPos.xyz - vWorld)));
        alpha *= smoothstep(0.05, 0.55, facing);
    }
    if (alpha < params.x)
        discard;
    vec3 colour = texel.rgb * (vTint.rgb + vBase * pointLights(vWorld, normalize(vNormal), params.y));
    // Glows fade into the fog by fading out; everything else fades towards the fog colour.
    if (params.z > 2.5)
        fragColour = vec4(colour * (1.0 - vFog), alpha);
    else
        fragColour = vec4(mix(colour, fogColour.rgb, vFog), alpha);
}
