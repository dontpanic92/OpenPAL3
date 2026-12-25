#version 450

layout(set = 0, binding = 0) uniform sampler2D source;
layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 outColor;

void main() {
    outColor = vec4(1.0) - texelFetch(source, ivec2(vUv * textureSize(source, 0)), 0);
}
