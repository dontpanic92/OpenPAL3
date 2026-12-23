#version 450

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;
    vec4 lightPos[16];
    vec4 lightColor[16];
    vec4 sunDir;
    vec4 sunColor;
    mat4 lightViewProj[3];
    vec4 cascadeSplits;
    vec4 shadowParams;
    vec4 fogColor;
    vec4 fogParams;
} frame;
layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
} mat;
layout(location = 0) in vec2 fragUv;
layout(location = 1) in vec4 diffuse;
layout(location = 2) in float fogDepth;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 color = texture(texSampler, fragUv) * diffuse;
    // A negative reference disables alpha testing, including at alpha zero.
    if (mat.misc.x >= 0.0 && color.a <= mat.misc.x) {
        discard;
    }
    if (frame.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float visibility = clamp((frame.fogParams.z - fogDepth) /
            max(frame.fogParams.z - frame.fogParams.y, 0.0001), 0.0, 1.0);
        color.rgb = mix(frame.fogColor.rgb, color.rgb, visibility);
    }
    outColor = color;
}
