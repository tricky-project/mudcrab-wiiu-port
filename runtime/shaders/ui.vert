#version 450

layout(location = 0) in vec2 aPosition; // pixels, origin top-left
layout(location = 1) in vec2 aUV;
layout(location = 2) in vec4 aColour;

layout(binding = 0, std140) uniform Screen {
    vec4 scale; // x: 2 / width, y: 2 / height
};

layout(location = 0) out vec2 vUV;
layout(location = 1) out vec4 vColour;

void main()
{
    gl_Position = vec4(aPosition.x * scale.x - 1.0, 1.0 - aPosition.y * scale.y, 0.0, 1.0);
    vUV = aUV;
    vColour = aColour;
}
