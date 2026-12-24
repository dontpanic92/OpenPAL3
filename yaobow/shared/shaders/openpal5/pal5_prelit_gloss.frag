#version 450
#extension GL_GOOGLE_include_directive : require

layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 0, binding = 1) uniform sampler2DArray shadowMap;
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
    vec4 pal3FogParams;
    vec4 pal3FogColor;
    vec4 grassColor;
    vec4 waterTime;
    vec4 pal5StaticGlossLift;
    vec4 pal5SkinLighting;
    vec4 pal5PrelitAmbient;
} perFrameUbo;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
} material;
layout(location = 0) in vec2 fragUv;
layout(location = 1) in vec3 worldPosition;
layout(location = 2) in vec4 diffuse;
layout(location = 3) in vec4 gloss;
layout(location = 0) out vec4 outColor;

#include "projected_sun_shadow.glsl"
#include "cascaded_sun_shadow.glsl"

void main() {
    if (perFrameUbo.timeParams.z == 2.0 && worldPosition.y < perFrameUbo.timeParams.w) {
        discard;
    }
    vec4 sampled = texture(texSampler, fragUv);
    float alpha = sampled.a * diffuse.a;
    if (alpha < material.misc.x) {
        discard;
    }
    float depth = -(vec4(worldPosition, 1) * perFrameUbo.view).z;
    vec3 rgb;
    if (perFrameUbo.shadowParams.x > 0.5) {
        float visibility = perFrameUbo.cascadeSplits.w == 0.0
            ? projectedSunVisibility(worldPosition, depth, false, true)
            : cascadedSunVisibility(worldPosition, depth);
        // gloss_sm4p copies raw vertex ambient and caps sun at its remaining headroom.
        vec3 ambient = perFrameUbo.pal5PrelitAmbient.w > 0.5
            ? perFrameUbo.pal5PrelitAmbient.rgb : perFrameUbo.ambient.rgb;
        vec3 sun = min(perFrameUbo.sunColor.rgb * gloss.w, 1.0 - ambient);
        rgb = sampled.rgb * diffuse.rgb * (1.0 + gloss.rgb)
            * min(ambient + sun * visibility, 1.0);
    } else {
        rgb = sampled.rgb * (diffuse.rgb + gloss.rgb);
    }
    rgb = clamp(rgb, 0.0, 1.0) * alpha;
    if (perFrameUbo.fogParams.x > 0.5 && material.misc.w < 0.5) {
        float visibility = clamp((perFrameUbo.fogParams.z - depth) /
            max(perFrameUbo.fogParams.z - perFrameUbo.fogParams.y, 1e-4), 0.0, 1.0);
        rgb = mix(perFrameUbo.fogColor.rgb * alpha, rgb, visibility);
    }
    outColor = vec4(rgb, alpha);
}
