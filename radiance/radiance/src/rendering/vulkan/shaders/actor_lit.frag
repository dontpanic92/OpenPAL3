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
    vec4 fogParams;          // x = enabled, y = start depth, z = end depth, w = unused
    vec4 timeParams;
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
layout(location = 5) in vec3 fragDiffuse;

layout(location = 0) out vec4 outColor;

#include "projected_sun_shadow.glsl"
#include "cascaded_sun_shadow.glsl"

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (perFrameUbo.cascadeSplits.w == 0.0) {
        return projectedSunVisibility(worldPos, viewZ, false, false);
    }
    return cascadedSunVisibility(worldPos, viewZ);
}

void main() {
    if (perFrameUbo.timeParams.z == 2.0 && fragWorldPos.y < perFrameUbo.timeParams.w) {
        discard;
    }
    vec4 sampled = texture(texSampler, fragTexCoord);
    float outAlpha = sampled.a * mat.tint.a;
    if (ALPHA_TEST && (ALPHA_BLEND ? outAlpha : sampled.a) < mat.misc.x) {
        discard;
    }

    vec3 N = normalize(fragNormal);
    vec3 diffLit;
    vec3 specTerm = vec3(0.0);

    if (mat.misc.z > 0.5) {
        // tree.psh combines vertex colors and albedo without sampling shadows.
        diffLit = fragDiffuse;
    } else {
        vec3 baseLit = perFrameUbo.ambient.rgb;

        if (perFrameUbo.sunDir.w > 0.5) {
            vec3 Ls = normalize(perFrameUbo.sunDir.xyz);
            float rawNdl = dot(N, Ls);
            float ndlS = max(rawNdl, 0.0);
            float visS = sunVisibility(fragWorldPos);
            if (perFrameUbo.shadowParams.x > 0.5) {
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

        diffLit = clamp(baseLit * mat.tint.rgb, vec3(0.0), vec3(1.0));
    }

    int count = int(perFrameUbo.ambient.w);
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

    vec3 rgb = min(sampled.rgb * (diffLit + specTerm) * mat.tint.a, vec3(outAlpha));
    outColor = vec4(rgb, outAlpha);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float d = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - d) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        vec3 fogRgb = ALPHA_TEST && !ALPHA_BLEND ? perFrameUbo.fogColor.rgb : perFrameUbo.fogColor.rgb * outColor.a;
        outColor.rgb = mix(fogRgb, outColor.rgb, vis);
    }
}
