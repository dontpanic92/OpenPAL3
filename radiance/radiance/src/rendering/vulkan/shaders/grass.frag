#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 grass-wind — fragment stage.
//
// Identical sampling/fog behaviour to `simple_triangle.frag`: a single texture
// with an alpha-test cutout, plus linear distance fog. The grass billboard
// texture is baked CPU-side as the real `cao###` ground-grass color masked by
// a blade-shaped alpha (see `openpal5::grass`), so the silhouette reads as a
// tuft while the color is authentic. The wind sway lives entirely in
// `grass.vert`; this stage is colour-only.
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

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    int cascade = selectCascade(worldPos);
    float vis = sampleCascadeBilinearPcf(worldPos, cascade);
    if (cascade < 2) {
        float splitFar = cascade == 0 ? perFrameUbo.cascadeSplits.x : perFrameUbo.cascadeSplits.y;
        float blendZone = splitFar * 0.12;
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

    // PAL5 `grass_sm.psh` / `grassLow.psh`: multiply sampled alpha by
    // `alphaBooster` (`c8.x` / `c0.x`) before alpha-test. Boosting slightly
    // above 1.0 up close preserves thin mip/bilinear-filtered blade tips, then
    // fades smoothly to 0 before the chunk's distance cull.
    float alphaBoost = 1.4;
    if (mat.uv_xform.w > mat.uv_xform.z) {
        alphaBoost *= clamp(
            (mat.uv_xform.w - viewDepth) / max(mat.uv_xform.w - mat.uv_xform.z, 1e-4),
            0.0,
            1.0
        );
    }

    vec4 sampled = texture(texSampler, fragTexCoord);
    if (ALPHA_TEST && sampled.a * alphaBoost < mat.misc.x) {
        discard;
    }

    // PAL5 `grass_sm.psh`: upward-facing grass lighting with 3x3 PCF shadow
    // visibility and `0.6 * sunColor` diffuse scale, saturated to `[0, 1]`.
    vec3 lit = perFrameUbo.ambient.rgb;
    if (perFrameUbo.sunDir.w > 0.5) {
        float ndlS = max(normalize(perFrameUbo.sunDir.xyz).y, 0.0);
        float visS = sunVisibility(fragWorldPos);
        lit += perFrameUbo.sunColor.rgb * 0.6 * ndlS * visS;
    }
    lit = clamp(lit, vec3(0.0), vec3(1.0));

    // `AlphaTest` writes directly without blending (`ONE / ZERO`), while
    // `TextureStore::get_or_update` premultiplied `sampled.rgb` by `sampled.a`.
    // Un-premultiply for cutout blades so thin tips keep their bright green
    // instead of darkening by ~40-50%.
    vec3 baseRgb = ALPHA_TEST
        ? (sampled.a > 1e-4 ? sampled.rgb / sampled.a : vec3(0.0))
        : sampled.rgb;
    float cov = ALPHA_TEST
        ? 1.0
        : clamp(mat.tint.a * fragCoverage * min(alphaBoost, 1.0), 0.0, 1.0);
    float outAlpha = ALPHA_TEST ? 1.0 : sampled.a * cov;
    outColor = vec4(baseRgb * mat.tint.rgb * lit * cov, outAlpha);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - viewDepth) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(perFrameUbo.fogColor.rgb * outColor.a, outColor.rgb, vis);
    }
}
