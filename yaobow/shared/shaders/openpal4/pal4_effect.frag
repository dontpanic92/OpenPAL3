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
} frame;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 ambient;
} material;

layout(location = 0) in vec2 fragUv;
layout(location = 1) in vec4 diffuse;
layout(location = 2) in vec3 worldPosition;
layout(location = 0) out vec4 outColor;

void main() {
    // Keep straight RGBA through filtering; the pipeline applies SRC_ALPHA.
    outColor = texture(texSampler, fragUv) * diffuse;
    if (material.ambient.z > 0.5) {
        outColor *= material.tint;
    }
    if (outColor.a < material.misc.x) {
        discard;
    }
    if (frame.fogParams.x > 0.5 && material.misc.w < 0.5) {
        float depth = -(vec4(worldPosition, 1.0) * frame.view).z;
        vec3 fog = frame.fogParams.xyz;
        float visibility = fog.x > 1.5
            ? exp(-pow(max(depth, 0.0) * fog.y, fog.z))
            : clamp((fog.z - depth) / max(fog.z - fog.y, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(frame.fogColor.rgb, outColor.rgb, visibility);
    }
}
