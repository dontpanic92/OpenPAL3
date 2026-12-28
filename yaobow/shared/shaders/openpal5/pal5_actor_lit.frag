#version 450
#extension GL_ARB_separate_shader_objects : enable

// Shared dynamic lighting. PAL5's opaque static gloss interpolates lighting
// from vertices; other draws keep the per-fragment path:
// - Zero-floor Lambert directional sun scaled by 0.6 (`c12 = 0.6 * sunColor`)
// - Overbright excess (`max(ambient + sunDiff - 1.0, 0.0)`) + Phong specular
//   (`pow(R·V, 32)` gated on `N·L >= 0` and shadow visibility) scaled by
//   `0.3 * sunColor` (`c13`), modulating albedo (`tex * (oD0 + pointLights + oD1)`)
// - D3D9 COLOR0 saturation of ambient + sun to `[0, 1]` before adding local
//   point lights, and premultiplied-alpha saturation before linear fog.

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(constant_id = 1) const bool ALPHA_BLEND = false;
layout(constant_id = 5) const bool VERTEX_GLOSS = false;
layout(constant_id = 6) const bool PAL5_SKIN = false;
layout(constant_id = 9) const int SKIN_ALPHA_REF = 0; // >=, <=, 256: disabled; immediate adds 512

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;            // rgb = ambient color, w = light count
    vec4 lightPos[16];       // xyz = world position
    vec4 lightColor[16];     // rgb = color
    vec4 sunDir;             // xyz = dir toward sun, w = enabled (1/0)
    vec4 sunColor;           // rgb = sun color
    mat4 lightViewProj[3];   // per-cascade world -> shadow clip space
    vec4 cascadeSplits;      // xyz = view-space far depth of cascades 0..2
    vec4 shadowParams;       // x = enabled, y = bias, z = 1/size, w = pcf radius
    vec4 fogColor;           // rgb = linear fog color
    vec4 fogParams;          // x = general fog, y = start depth, z = end depth, w = secondary fog
    vec4 timeParams;
    vec4 pal3FogParams;
    vec4 pal3FogColor;
    vec4 grassColor;
    vec4 waterTime;
    vec4 pal5StaticGlossLift; // rgb = extra lit-side ambient, w = enabled
    vec4 pal5SkinLighting;
} perFrameUbo;

layout(set = 0, binding = 1) uniform sampler2DArray shadowMap;
layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;               // x = alpha_ref (only when ALPHA_TEST), w = fog_exempt
    vec4 uv_xform;
    vec4 reflectance;
    vec4 skinAmbient;
} mat;

layout(location = 0) in vec2 fragTexCoord;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in vec3 fragNormal;
layout(location = 4) in vec4 fragPointAndNdl;
layout(location = 5) in vec3 fragDiffuse;
layout(location = 6) in vec3 fragGloss;

layout(location = 0) out vec4 outColor;

#include "projected_sun_shadow.glsl"
#include "cascaded_sun_shadow.glsl"

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (perFrameUbo.cascadeSplits.w == 0.0) {
        bool harborGloss = VERTEX_GLOSS && perFrameUbo.pal5StaticGlossLift.w > 0.5;
        return projectedSunVisibility(worldPos, viewZ, false, harborGloss, PAL5_SKIN ? 3 : 0);
    }
    return cascadedSunVisibility(worldPos, viewZ);
}

void main() {
    if (perFrameUbo.timeParams.z == 2.0 && fragWorldPos.y < perFrameUbo.timeParams.w) {
        discard;
    }
    vec4 sampled = texture(texSampler, fragTexCoord);
    float outAlpha = sampled.a * mat.tint.a;
    const int alphaRef = SKIN_ALPHA_REF >= 512 ? SKIN_ALPHA_REF - 512 : SKIN_ALPHA_REF;
    if (alphaRef != 0 && alphaRef != 256) {
        int alpha8 = int(clamp(outAlpha, 0.0, 1.0) * 255.0 + 0.5);
        if (alphaRef > 0 ? alpha8 < alphaRef : alpha8 > -alphaRef) {
            discard;
        }
    } else if (alphaRef != 256 && (ALPHA_TEST || (PAL5_SKIN && mat.misc.x > 0.0)) &&
            (ALPHA_BLEND ? outAlpha : sampled.a) < mat.misc.x) {
        discard;
    }

    vec3 N = normalize(fragNormal);
    vec3 diffLit;
    vec3 specTerm = vec3(0.0);

    if (PAL5_SKIN) {
        if (perFrameUbo.shadowParams.x > 0.5 && perFrameUbo.sunDir.w > 0.5) {
            float ndl = max(fragPointAndNdl.w, 0.0);
            bool skinAmbientOverride = mat.skinAmbient.w < 0.0 && perFrameUbo.pal5SkinLighting.y > 0.5;
            float ambientMix = perFrameUbo.pal5SkinLighting.x;
            vec3 ambient = skinAmbientOverride
                ? ambientMix * mat.skinAmbient.rgb + max(1.0 - ambientMix, 0.0) * perFrameUbo.ambient.rgb
                : perFrameUbo.ambient.rgb;
            // Both retail sm.psh callbacks upload full ambient and sun and zero c8.rgb.
            vec3 sun = perFrameUbo.sunColor.rgb * ndl * sunVisibility(fragWorldPos);
            vec3 lit = ambient + sun + fragPointAndNdl.rgb;
            diffLit = min(lit, vec3(1.0)) * mat.tint.rgb;
        } else {
            diffLit = fragDiffuse;
        }
    } else if (VERTEX_GLOSS) {
        vec3 points = fragPointAndNdl.rgb;
        if (perFrameUbo.shadowParams.x > 0.5 && perFrameUbo.sunDir.w > 0.5) {
            float ndl = max(fragPointAndNdl.w, 0.0);
            vec3 ambient = perFrameUbo.ambient.rgb;
            vec3 sun = perFrameUbo.sunColor.rgb;
            bool authored = perFrameUbo.pal5StaticGlossLift.w > 0.5;
            vec3 direct = authored
                ? sun * ndl + perFrameUbo.pal5StaticGlossLift.rgb * min(ndl * 5.0, 1.0)
                : sun * (0.6 * ndl) + ambient * (0.38 * min(ndl * 4.0, 1.0));
            vec3 diffuse = (authored ? ambient : ambient * 0.62)
                + direct * sunVisibility(fragWorldPos);
            diffLit = (diffuse + points) * mat.tint.rgb * (vec3(1.0) + fragGloss);
        } else {
            diffLit = fragDiffuse + points + fragGloss;
        }
    } else if (mat.misc.z > 0.5) {
        // tree.psh combines vertex colors and albedo without sampling shadows.
        diffLit = fragDiffuse;
    } else {
        vec3 baseLit = perFrameUbo.ambient.rgb;

        // Directional sun (parallel, no attenuation): PAL5 `gloss_lit_np.vsh`
        // uses zero-floor Lambert (`max(N·L, 0)`), `c12 = 0.6 * sunColor`, and
        // computes `oD1 = clamp((max(ambient + sunDiff - 1, 0) + pow(R·V, 32)) * c13, 0, 1)`
        // with `c13 = 0.3 * sunColor`.
        if (perFrameUbo.sunDir.w > 0.5) {
            vec3 Ls = normalize(perFrameUbo.sunDir.xyz);
            float rawNdl = dot(N, Ls);
            float ndlS = max(rawNdl, 0.0);
            float visS = sunVisibility(fragWorldPos);
            if (perFrameUbo.shadowParams.x > 0.5) {
                // PAL5 `sm.psh` / `gloss_lit_sm4p.psh` 3-term shadow-ambient split:
                // shadowed base `c2` + `vis * (c3 * ndl + c7 * min(ndl * c1.z, 1))`.
                vec3 shadowAmbient = perFrameUbo.ambient.rgb * 0.62;
                vec3 litLift = perFrameUbo.ambient.rgb * 0.38 * clamp(ndlS * 4.0, 0.0, 1.0);
                baseLit = shadowAmbient + visS * (litLift + perFrameUbo.sunColor.rgb * 0.6 * ndlS);
            } else {
                baseLit += perFrameUbo.sunColor.rgb * 0.6 * ndlS * visS;
            }

            vec3 excess = max(baseLit - vec3(1.0), vec3(0.0));
            float spec = 0.0;
            if (rawNdl >= 0.0 && visS > 0.0) {
                vec3 viewPos = (vec4(fragWorldPos, 1.0) * perFrameUbo.view).xyz;
                vec3 viewDir = normalize(-viewPos);
                vec3 viewLightDir = normalize((vec4(Ls, 0.0) * perFrameUbo.view).xyz);
                vec3 viewNormal = normalize((vec4(N, 0.0) * perFrameUbo.view).xyz);
                vec3 reflected = reflect(-viewLightDir, viewNormal);
                float rdv = max(dot(reflected, viewDir), 0.0);
                spec = pow(rdv, 32.0) * visS;
            }
            vec3 specColor = perFrameUbo.sunColor.rgb * 0.3;
            specTerm = clamp((excess + vec3(spec)) * specColor, vec3(0.0), vec3(1.0));
        }

        // D3D9 oD0 saturation to [0, 1] after multiplying by material tint, then
        // add local point lights (`t1_texcoord1` in `gloss.psh`).
        diffLit = clamp(baseLit * mat.tint.rgb, vec3(0.0), vec3(1.0));
    }

    int count = VERTEX_GLOSS || PAL5_SKIN ? 0 : int(perFrameUbo.ambient.w);
    for (int i = 0; i < count; i++) {
        vec3 d = perFrameUbo.lightPos[i].xyz - fragWorldPos;
        float dist = length(d);
        vec3 L = dist > 0.0 ? d / dist : vec3(0.0, 1.0, 0.0);
        float ndl = max(dot(N, L), 0.2);

        float outer = perFrameUbo.lightPos[i].w;
        float inner = perFrameUbo.lightColor[i].w;
        float atten = 1.0;
        if (outer < 1.0e18) {
            float edge0 = max(inner, outer * 0.85);
            atten = 1.0 - smoothstep(edge0, outer, dist);
        }

        diffLit += perFrameUbo.lightColor[i].rgb * ndl * atten;
    }

    // `gloss.psh`: `min(tex.rgb * (oD0 + pointLights) + tex.rgb * oD1, 1.0)`.
    // Premultiplied-alpha invariant: `sampled.rgb` is premultiplied by
    // `sampled.a`, so clamping to `vec3(outAlpha)` saturates straight RGB to
    // `[0, 1]` without distorting translucent/cutout edges.
    vec3 rgb = min(sampled.rgb * (diffLit + specTerm) * mat.tint.a, vec3(outAlpha));
    outColor = vec4(rgb, outAlpha);

    // Linear distance fog (gated on scene fog + per-material exemption). Blend
    // the (premultiplied) output toward the fog color by view-space depth so
    // distant geometry fades out; `fogColor * outColor.a` keeps the result
    // premultiplied. Matches PAL5's D3D9 linear eye-space fog.
    // Retail plain skin takes shader-local fog in the three-region projected pass.
    bool projectedSkinFog = PAL5_SKIN && perFrameUbo.cascadeSplits.w == 0.0 &&
        perFrameUbo.cascadeSplits.z == 3.0;
    bool secondaryFog = (VERTEX_GLOSS || projectedSkinFog) &&
        perFrameUbo.shadowParams.x > 0.5 && perFrameUbo.fogParams.w > 0.5;
    if ((perFrameUbo.fogParams.x > 0.5 || secondaryFog) && mat.misc.w < 0.5) {
        float d = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - d) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        vec3 fogRgb = ALPHA_TEST && !ALPHA_BLEND ? perFrameUbo.fogColor.rgb : perFrameUbo.fogColor.rgb * outColor.a;
        outColor.rgb = mix(fogRgb, outColor.rgb, vis);
    }
}
