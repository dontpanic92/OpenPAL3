#version 450

layout(set = 2, binding = 0) uniform sampler2D texSampler;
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
    vec4 timeParams;
} frame;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
} material;
layout(location = 0) in vec2 fragUv;
layout(location = 1) in vec3 worldPosition;
layout(location = 2) in vec4 diffuse;
layout(location = 3) in vec3 specular;
layout(location = 0) out vec4 outColor;

void main() {
    if (frame.timeParams.z == 2.0 && worldPosition.y < frame.timeParams.w) {
        discard;
    }
    vec4 sampled = texture(texSampler, fragUv);
    float alpha = sampled.a * diffuse.a;
    if (alpha < material.misc.x) {
        discard;
    }
    vec3 rgb = clamp(sampled.rgb * (diffuse.rgb + specular), 0.0, 1.0) * alpha;
    if (frame.fogParams.x > 0.5 && material.misc.w < 0.5) {
        float depth = -(vec4(worldPosition, 1) * frame.view).z;
        float visibility = clamp((frame.fogParams.z - depth) /
            max(frame.fogParams.z - frame.fogParams.y, 1e-4), 0.0, 1.0);
        rgb = mix(frame.fogColor.rgb * alpha, rgb, visibility);
    }
    outColor = vec4(rgb, alpha);
}
