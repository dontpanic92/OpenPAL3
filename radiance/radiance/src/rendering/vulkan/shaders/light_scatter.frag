#version 450

layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 color;
layout(set = 0, binding = 0) uniform sampler2D source;
layout(push_constant) uniform Scatter {
    vec2 center;
    float decay;
    float exposure;
    vec4 bounds;
} scatter;

void main() {
    if (any(lessThan(vUv, scatter.bounds.xy)) || any(greaterThan(vUv, scatter.bounds.zw))) {
        color = vec4(0.0);
        return;
    }
    vec2 uv = vUv;
    vec2 stepUv = (scatter.center - uv) * (0.5 / 128.0);
    vec3 sum = texture(source, uv).rgb;
    float weight = 0.15;
    for (int i = 0; i < 80; ++i) {
        uv += stepUv;
        sum += texture(source, uv).rgb * weight;
        weight *= scatter.decay;
    }
    color = vec4(sum * scatter.exposure, 1.0);
}
