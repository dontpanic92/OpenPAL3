#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 terrain splat — fragment stage.
//
// Composites up to four terrain textures per-texel by a weight atlas using the
// original engine's LINEAR WEIGHTED SUM across all four RGBA channels
// (reverse-engineered from shipped `terra.vsh`, `terra4.psh`, `terra_sm4p.vsh`,
// and `terra4_sm4p.psh`, verified against RenderDoc captures):
//   blended = Σ_i tex_i(tileUV) * weight_i
// `blended.rgb` is the ground albedo; `blended.a` is the per-texel specular
// gloss mask stored in PAL5's DXT5 terrain textures. Unused slots carry zero
// weight; an overlay patch's active-layer weights sum to ~1, and an untextured
// patch is full weight on slot 0 (its base ground).
//
// Texture bindings (set 2, `texSampler[5]`):
//   texSampler[0..3] = terrain-texture layers for slots 0..3 (unused slots
//                      are padded with the base texture; their atlas weight is
//                      zeroed so they never blend in)
//   texSampler[4]    = per-block weight atlas; RGBA = slots 0,1,2,3 weights
//
// The weight atlas is sampled with the per-block UV (`fragAtlasUV`); the
// terrain textures tile in world space with transposed `(z, x)` orientation
// (`u = worldZ / 160, v = worldX / 160`, 2×2 repeats per 320-unit patch).
// All terrain textures are loaded raw (unpremultiplied RGBA) so both RGB albedo
// and the `.dds` alpha gloss channel survive intact.

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;            // rgb = ambient color, w = light count
    vec4 lightPos[16];       // xyz = world position, w = outer radius
    vec4 lightColor[16];     // rgb = color, w = inner radius
    vec4 sunDir;             // xyz = dir toward sun, w = enabled (1/0)
    vec4 sunColor;           // rgb = sun color
    mat4 lightViewProj[3];   // per-cascade world -> shadow clip space
    vec4 cascadeSplits;      // xyz = view-space far depth of cascades 0..2
    vec4 shadowParams;       // x = enabled, y = bias, z = 1/size, w = pcf radius
    vec4 fogColor;           // rgb = linear fog color
    vec4 fogParams;          // x = enabled, y = start depth, z = end depth
    vec4 timeParams;         // z = harbor reflection mode, w = water height
} perFrameUbo;

layout(set = 0, binding = 1) uniform sampler2DArray shadowMap;
layout(set = 2, binding = 0) uniform sampler2D texSampler[5];
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;               // x = sampled layer count (1..4), w = fog_exempt
    vec4 uv_xform;           // xy = world->tile scale, zw = unused
} mat;

layout(location = 0) in vec2 fragAtlasUV;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in vec4 fragPrelightNdl;
layout(location = 3) in vec4 fragDiffuseSpec;
layout(location = 4) in vec3 fragPointLight;

layout(location = 0) out vec4 outColor;

// Pick the cascade for a fragment by its camera view-space depth (positive
// forward): the first cascade whose split covers it, else the last.
int selectCascade(vec3 worldPos) {
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (viewZ <= perFrameUbo.cascadeSplits.x) return 0;
    if (viewZ <= perFrameUbo.cascadeSplits.y) return 1;
    return 2;
}

// Sample one CSM cascade with PAL5's 3×3 bilinear-weighted PCF kernel
// (`terra4_sm4p.psh` / `sm.psh`: weights `(1-f, 1, f) * 0.5` per axis).
float sampleCascadeBilinearPcf(vec3 worldPos, int cascade) {
    vec4 lp = vec4(worldPos, 1.0) * perFrameUbo.lightViewProj[cascade];
    vec3 proj = lp.xyz / lp.w;
    vec2 uv = proj.xy * 0.5 + 0.5;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || proj.z <= 0.0 || proj.z >= 1.0) {
        return 1.0;
    }
    float currentDepth = proj.z - perFrameUbo.shadowParams.y;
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

// Directional-shadow visibility for a world-space point with smooth cascade
// border blending (matching `terra4_sm4p.psh`).
#include "projected_sun_shadow.glsl"

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (perFrameUbo.cascadeSplits.w == 0.0) return projectedSunVisibility(worldPos, viewZ, true);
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
    if (perFrameUbo.timeParams.z == 2.0 && fragWorldPos.y < perFrameUbo.timeParams.w) {
        discard;
    }

    // PAL5 terrain vertices assign uv1 = (worldZ / 160, worldX / 160)
    // (2×2 repeats per 320-unit patch, transposed relative to world XZ).
    vec2 tileUV = fragWorldPos.zx * mat.uv_xform.xy;

    // Per-texel layer weights: r/g/b/a = overlay palette slot 0/1/2/3.
    vec4 w = texture(texSampler[4], fragAtlasUV);

    // Faithful to the original `terra4.psh` / `terra4_sm4p.psh`: terrain is a
    // LINEAR WEIGHTED SUM of all four RGBA channels of the ground textures by
    // the `.alp` blend weights:
    //   blended = Σ_i tex_i(tileUV) * weight_i
    // `blended.rgb` is albedo and `blended.a` is the per-texel specular gloss
    // mask from PAL5's DXT5 terrain textures.
    vec4 t0 = texture(texSampler[0], tileUV);
    // Padded slots share slot zero's sampler and texture. Keep their weights:
    // filtering the shared atlas can mix in weights from adjacent patches.
    vec4 t1 = mat.misc.x >= 2.0 ? texture(texSampler[1], tileUV) : t0;
    vec4 t2 = mat.misc.x >= 3.0 ? texture(texSampler[2], tileUV) : t0;
    vec4 t3 = mat.misc.x >= 4.0 ? texture(texSampler[3], tileUV) : t0;
    vec4 blended = t0 * w.r + t1 * w.g + t2 * w.b + t3 * w.a;
    vec3 lit = fragDiffuseSpec.rgb;
    vec3 specular = perFrameUbo.sunColor.rgb * (0.5 * fragDiffuseSpec.w);
    bool shadowed = perFrameUbo.sunDir.w > 0.5 && perFrameUbo.shadowParams.x > 0.5;
    if (shadowed) {
        float ndl = max(fragPrelightNdl.w, 0.0);
        vec3 ambient = perFrameUbo.ambient.rgb;
        // Retail terra4_sm4p: c2 = 0.65 * ambient, c7 = 0.35 * ambient,
        // c1.z = 5. Only the lift and direct sunlight depend on visibility.
        vec3 lift = ambient * 0.35 * min(ndl * 5.0, 1.0);
        vec3 sun = perFrameUbo.sunColor.rgb * (0.6 * ndl);
        lit = clamp((ambient * 0.65 + sunVisibility(fragWorldPos) * (lift + sun))
            * fragPrelightNdl.rgb, vec3(0.0), vec3(1.0));
        // The retail shadow variant uses a scalar gloss highlight. The
        // shadow-map visibility affects diffuse light, not this multiplier.
        specular = vec3(0.5 * fragDiffuseSpec.w);
    }

    vec3 col = blended.rgb * (vec3(1.0) + blended.a * specular);
    outColor = vec4(min(col * (lit + fragPointLight) * mat.tint.rgb, vec3(1.0)), 1.0);

    // Linear distance fog (gated). Terrain is opaque (alpha 1), so this is a
    // plain blend toward the fog color by view-space depth. Mirrors
    // `actor_lit.frag`.
    bool terrainFog = shadowed && perFrameUbo.fogParams.w > 0.5;
    if ((perFrameUbo.fogParams.x > 0.5 || terrainFog) && mat.misc.w < 0.5) {
        float d = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - d) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(perFrameUbo.fogColor.rgb, outColor.rgb, vis);
    }
}
