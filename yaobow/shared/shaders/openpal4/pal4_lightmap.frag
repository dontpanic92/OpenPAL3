#version 450

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(set = 2, binding = 0) uniform sampler2D atlases[2];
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
} material;

layout(location = 0) in vec2 diffuseUv;
layout(location = 1) in vec2 lightmapUv;
layout(location = 2) in vec3 worldPosition;
layout(location = 3) in vec4 vertexColor;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 baked = texture(atlases[0], lightmapUv);
    vec4 diffuse = texture(atlases[1], diffuseUv);
    vec4 lit = diffuse * baked * vertexColor * (1.0 + material.misc.y);
    outColor = clamp(lit * material.tint, 0.0, 1.0);
    if (material.misc.x > 0.0 ? outColor.a < material.misc.x : ALPHA_TEST && outColor.a <= 0.0) {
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
