#version 450

layout(binding = 0, std140) uniform Frame {
    mat4 viewProj;
    vec4 cameraPos;
    vec4 sunDir;
    vec4 fogColour;
    vec4 fogRange;
    vec4 sunColour;
    vec4 ambientColour;
    vec4 lightPos[8];
    vec4 lightColour[8];
};

layout(location = 0) in vec3 vColour;
layout(location = 1) in float vFog;

layout(location = 0) out vec4 fragColour;

void main()
{
    fragColour = vec4(mix(vColour, fogColour.rgb, vFog), 1.0);
}
