#version 450

layout(set = 0, binding = 0) uniform sampler2D uSrc;

layout(push_constant) uniform Push {
    vec2 uvOffset;
} pc;

layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 outColor;

void main() {
    // PAL5 512x512 bilinear 2x2 box-blur ping-pong pass:
    // odd passes sample at +0.5 texel, even passes at -0.5 texel.
    outColor = vec4(texture(uSrc, vUv + pc.uvOffset).rgb, 1.0);
}
