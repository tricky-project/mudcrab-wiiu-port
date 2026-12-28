#version 450

layout(binding = 0) uniform sampler2D uTexture;

layout(location = 0) in vec2 vUV;
layout(location = 1) in vec4 vColour;

layout(location = 0) out vec4 fragColour;

void main()
{
    fragColour = texture(uTexture, vUV) * vColour;
}
