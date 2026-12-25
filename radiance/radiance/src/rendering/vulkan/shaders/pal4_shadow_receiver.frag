#version 450

layout(set = 0, binding = 0) uniform sampler2D maskTexture;
layout(location = 0) in vec2 uv;
layout(location = 1) in float intensity;
layout(location = 0) out vec4 color;

void main() {
    color = vec4(texture(maskTexture, uv).rgb * intensity, 0.0);
}
