#version 450

layout(set = 0, binding = 0) uniform sampler2D uSrc;

layout(push_constant) uniform Push {
    vec4 threshold;
    vec4 gain;
} pc;

layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 outColor;

void main() {
    // PAL5 glow.psh: max(tex - c0, 0) * c1, where c1 = 1 / (1 - c0).
    vec3 c = texture(uSrc, vUv).rgb;
    vec3 bright = max(c - pc.threshold.rgb, vec3(0.0)) * pc.gain.rgb;
    outColor = vec4(bright, 1.0);
}
