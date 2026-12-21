#version 450

layout(set = 0, binding = 0) uniform sampler2D uScene;
layout(push_constant) uniform Push { uint enabled; uint seed; } pc;
layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 outColor;

uint randomAt(uint index) {
    uint a = 214013u;
    uint c = 2531011u;
    uint state = pc.seed;
    while (index != 0u) {
        if ((index & 1u) != 0u) state = state * a + c;
        c = c * (a + 1u);
        a *= a;
        index >>= 1u;
    }
    return state;
}

void main() {
    if (pc.enabled == 0u) {
        outColor = vec4(texture(uScene, vUv).rgb, 1.0);
        return;
    }
    uvec2 pixel = min(uvec2(vUv * 256.0), uvec2(255u));
    uint state = randomAt((pixel.y * 256u + pixel.x) * 2u + 1u);
    float first = float((state >> 16u) & 15u);
    state = state * 214013u + 2531011u;
    float second = float((state >> 16u) & 15u);
    float angle = (float(pixel.x) / 256.0 - 1.0 + float(pixel.y) / 256.0 - 1.0) * 12.566370964;
    float a = first + cos(angle) * 48.0;
    float b = second + sin(angle) * 48.0;
    // D3DFMT_V8U8 stores V first and U second; the fixed-function matrix is 0.01 * I.
    vec2 bump = vec2(trunc(a - b), trunc((a + b) * 0.5)) / 128.0;
    vec2 uv = clamp(vUv + bump * 0.01, vec2(0.0), vec2(1.0));
    outColor = vec4(texture(uScene, uv).rgb, 1.0);
}
