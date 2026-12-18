#version 450

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(constant_id = 1) const bool ALPHA_BLEND = false;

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
} perFrameUbo;

layout(set = 2, binding = 0) uniform sampler2D texSampler[2];
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc; // x = coverage cutoff, w = fog exempt
    vec4 uv_xform;
} mat;

layout(location = 0) in vec2 diffuseUv;
layout(location = 1) in vec2 lightmapUv;
layout(location = 2) in vec3 worldPos;
layout(location = 3) in vec3 pointColor;
layout(location = 4) flat in vec2 pointCoverage;
layout(location = 5) in float fogVisibility;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 lightmap = texture(texSampler[0], lightmapUv);
    vec4 diffuse = texture(texSampler[1], diffuseUv);
    // Both _1L effects double alpha, unlike the unlit geom_t_1M passes.
    bool doubleAlpha = pointCoverage.x > 0.0 || !(ALPHA_TEST || ALPHA_BLEND);
    float alpha = min((doubleAlpha ? 2.0 : 1.0) * lightmap.a * diffuse.a * pointCoverage.y, 1.0);
    if ((ALPHA_TEST && alpha < mat.misc.x) || (ALPHA_BLEND && alpha <= 0.0)) {
        discard;
    }

    // _1L adds Gouraud color to the atlas in stage 0. D3D clamps that
    // result before stage 1 modulates it with the diffuse texture.
    vec3 rgb = clamp(2.0 * min(lightmap.rgb + pointColor, 1.0) * diffuse.rgb, 0.0, 1.0);
    if (perFrameUbo.pal3FogParams.x > 0.0 && mat.misc.w < 0.5) {
        rgb = mix(perFrameUbo.pal3FogColor.rgb, rgb, fogVisibility);
    } else if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float distance = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
        float start = perFrameUbo.fogParams.y;
        float end = perFrameUbo.fogParams.z;
        float visibility = clamp((end - distance) / max(end - start, 1e-4), 0.0, 1.0);
        rgb = mix(perFrameUbo.fogColor.rgb, rgb, visibility);
    }
    outColor = vec4(ALPHA_BLEND ? rgb * alpha : rgb, alpha);
}
