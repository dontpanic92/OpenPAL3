#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 grass-wind — fragment stage.
//
// Authored atlas cutout, map grass tint, shadow reception, and fog.
layout(constant_id = 0) const bool ALPHA_TEST = true;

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
    vec4 fogColor;           // rgb = linear fog color
    vec4 fogParams;          // x = enabled, y = start depth, z = end depth
    vec4 timeParams;
    vec4 pal3FogParams;
    vec4 pal3FogColor;
    vec4 grassColor;        // RGB tint; w = fraction retained in full shadow
} perFrameUbo;

layout(set = 0, binding = 1) uniform sampler2DArray shadowMap;
layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;       // x = alpha_ref (only consulted when ALPHA_TEST is true)
                     // w = fog_exempt
    vec4 uv_xform;   // x = wind strength, y = wind speed (consumed in vert)
                     // z = fade start depth, w = fade end depth (0 = disabled)
} mat;

layout(location = 0) in vec2 fragTexCoord;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in float fragCoverage;   // per-cell density coverage (0..1)
layout(location = 0) out vec4 outColor;

int selectCascade(vec3 worldPos) {
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (viewZ <= perFrameUbo.cascadeSplits.x) return 0;
    if (viewZ <= perFrameUbo.cascadeSplits.y) return 1;
    return 2;
}

float sampleCascadeBilinearPcf(vec3 worldPos, int cascade) {
    vec4 lp = vec4(worldPos, 1.0) * perFrameUbo.lightViewProj[cascade];
    vec3 proj = lp.xyz / lp.w;
    vec2 uv = proj.xy * 0.5 + 0.5;
    float depth = proj.z;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || depth <= 0.0 || depth >= 1.0) {
        return 1.0;
    }
    float currentDepth = depth - perFrameUbo.shadowParams.y;
    float texel = perFrameUbo.shadowParams.z * max(perFrameUbo.shadowParams.w, 1.0);
    vec2 f = fract(uv / texel);
    float wx[3] = float[3]((1.0 - f.x) * 0.5, 0.5, f.x * 0.5);
    float wy[3] = float[3]((1.0 - f.y) * 0.5, 0.5, f.y * 0.5);
    float visible = 0.0;
    for (int y = -1; y <= 1; y++) {
        float row = 0.0;
        for (int x = -1; x <= 1; x++) {
            float closest = texture(shadowMap, vec3(uv + vec2(x, y) * texel, float(cascade))).r;
            row += (currentDepth <= closest ? 1.0 : 0.0) * wx[x + 1];
        }
        visible += row * wy[y + 1];
    }
    return visible;
}

#include "projected_sun_shadow.glsl"

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (perFrameUbo.cascadeSplits.w == 0.0) return projectedSunVisibility(worldPos, viewZ, false);
    if (viewZ > perFrameUbo.cascadeSplits.z) return 1.0;
    int cascade = selectCascade(worldPos);
    float vis = sampleCascadeBilinearPcf(worldPos, cascade);
    if (cascade < 2) {
        float splitFar = cascade == 0 ? perFrameUbo.cascadeSplits.x : perFrameUbo.cascadeSplits.y;
        float blendZone = splitFar * perFrameUbo.cascadeSplits.w;
        if (viewZ > splitFar - blendZone) {
            float t = clamp((viewZ - (splitFar - blendZone)) / max(blendZone, 1e-4), 0.0, 1.0);
            float nextVis = sampleCascadeBilinearPcf(worldPos, cascade + 1);
            vis = mix(vis, nextVis, t);
        }
    }
    return vis;
}

void main() {
    float viewDepth = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;

    // Retail PAL5 supplies the patch fade in the alpha gain. Other scenes
    // may still configure the older view-depth fade.
    float fade = 1.0;
    if (mat.uv_xform.w > mat.uv_xform.z) {
        fade = clamp(
            (mat.uv_xform.w - viewDepth) / max(mat.uv_xform.w - mat.uv_xform.z, 1e-4),
            0.0,
            1.0
        );
    }

    vec4 sampled = texture(texSampler, fragTexCoord);
    float alpha = clamp(sampled.a * mat.tint.a * fade, 0.0, 1.0);
    if (ALPHA_TEST && alpha < mat.misc.x) {
        discard;
    }

    vec3 lit = perFrameUbo.grassColor.rgb;
    if (perFrameUbo.shadowParams.x > 0.5) {
        // Retail splits the grass tint into Ambient and its remaining contribution.
        float visibility = sunVisibility(fragWorldPos);
        lit = min(lit * mix(perFrameUbo.grassColor.w, 1.0, visibility), vec3(1.0));
    }

    // Blend surviving cutout fragments too. Their atlas is straight-alpha,
    // so premultiply after filtering and applying the patch's alpha gain.
    float coverage = clamp(mat.tint.a * fragCoverage * min(1.4 * fade, 1.0), 0.0, 1.0);
    vec4 grass = ALPHA_TEST ? vec4(sampled.rgb * alpha, alpha) : sampled * coverage;
    outColor = vec4(grass.rgb * mat.tint.rgb * lit, grass.a);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - viewDepth) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(perFrameUbo.fogColor.rgb * outColor.a, outColor.rgb, vis);
    }
}
