#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(constant_id = 2) const bool PAL5_RIGID_BUMP = false;
layout(constant_id = 6) const bool PAL5_SKIN = false;
layout(constant_id = 9) const int SKIN_ALPHA_REF = 0;
layout(constant_id = 10) const int SKIN_BUMP_VARIANT = 0;

// Both retail skin callbacks upload these coefficients for normalmap*_b.
const float BUMP_B_ALPHA_OFFSET = 0.25;
const float BUMP_B_SPEC_THRESHOLD = 0.78;
const float BUMP_B_SPEC_GAIN = 4.55;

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
} perFrameUbo;

layout(set = 0, binding = 1) uniform sampler2DArray shadowMap;
layout(set = 2, binding = 0) uniform sampler2D texSampler[2];
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 reflectance;
    vec4 emissive;
} mat;

layout(location = 0) in vec2 fragTexCoord;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in vec3 fragNormal;
layout(location = 3) in vec3 fragTangent;
layout(location = 4) in vec3 fragBitangent;
layout(location = 5) in vec3 fragViewDirection;
layout(location = 6) in vec3 fragPointLight;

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

#include "projected_sun_shadow.glsl"

float sunVisibility(vec3 worldPos) {
    if (perFrameUbo.shadowParams.x < 0.5) {
        return 1.0;
    }
    float viewZ = -(vec4(worldPos, 1.0) * perFrameUbo.view).z;
    if (perFrameUbo.cascadeSplits.w == 0.0) {
        return projectedSunVisibility(worldPos, viewZ, false, false, PAL5_SKIN ? 4 : 0);
    }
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

vec3 tangentSpaceNormal(vec3 normalSample, vec3 geometricNormal, vec3 tangentInput,
                        bool rigidBump) {
    if ((rigidBump && dot(fragBitangent, fragBitangent) > 1e-8) || PAL5_SKIN) {
        // The native shader interpolates the vertex basis, not a per-pixel orthonormalization.
        vec3 mapped = normalize(normalSample - 0.5);
        return tangentInput * mapped.x + fragBitangent * mapped.y + fragNormal * mapped.z;
    }
    vec3 ortho = tangentInput - geometricNormal * dot(tangentInput, geometricNormal);
    float lenSq = dot(ortho, ortho);
    if (lenSq < 1e-8) {
        return geometricNormal;
    }
    vec3 tangent = ortho * inversesqrt(lenSq);
    vec3 bitangent = normalize(cross(tangent, geometricNormal));
    vec3 mapped = normalSample * 2.0 - 1.0;
    return normalize(tangent * mapped.x + bitangent * mapped.y + geometricNormal * mapped.z);
}

void main() {
    if (perFrameUbo.timeParams.z == 2.0 &&
            fragWorldPos.y < perFrameUbo.timeParams.w) {
        discard;
    }
    vec4 diffuseSample = texture(texSampler[0], fragTexCoord);
    bool shadowedSkin = PAL5_SKIN && perFrameUbo.shadowParams.x > 0.5;
    float outAlpha = diffuseSample.a * mat.tint.a;
    float specMask = 1.0;
    if (SKIN_BUMP_VARIANT == 1) {
        outAlpha = mat.tint.a;
        specMask = diffuseSample.a;
    } else if (SKIN_BUMP_VARIANT == 2) {
        float raisedAlpha = diffuseSample.a + BUMP_B_ALPHA_OFFSET;
        outAlpha = shadowedSkin
            ? min(raisedAlpha, 1.0) * mat.tint.a
            : min(raisedAlpha * mat.tint.a, 1.0);
        specMask = max(diffuseSample.a - BUMP_B_SPEC_THRESHOLD, 0.0) * BUMP_B_SPEC_GAIN;
    }
    const int immediateRef = SKIN_ALPHA_REF - 512;
    if (immediateRef > 0 && immediateRef < 256) {
        int alpha8 = int(clamp(outAlpha, 0.0, 1.0) * 255.0 + 0.5);
        if (alpha8 < immediateRef) {
            discard;
        }
    } else if (immediateRef != 256 && ((PAL5_SKIN && outAlpha < mat.misc.x) ||
            (!PAL5_SKIN && ALPHA_TEST && diffuseSample.a < mat.misc.x))) {
        discard;
    }

    bool rigidBump = PAL5_RIGID_BUMP && perFrameUbo.shadowParams.x < 0.5;
    vec3 geomNormal = normalize(fragNormal);
    vec3 normal = tangentSpaceNormal(
        texture(texSampler[1], fragTexCoord).rgb,
        geomNormal,
        fragTangent,
        rigidBump
    );

    bool authoredAmbient =
        (PAL5_RIGID_BUMP || shadowedSkin) && mat.emissive.w < 0.0 &&
        perFrameUbo.pal5SkinLighting.y > 0.5;
    float ambientMix = perFrameUbo.pal5SkinLighting.x;
    vec3 baseAmbient = authoredAmbient
        ? ambientMix * mat.emissive.rgb + max(1.0 - ambientMix, 0.0) * perFrameUbo.ambient.rgb
        : perFrameUbo.ambient.rgb * (PAL5_RIGID_BUMP ? 1.0 : mat.reflectance.x);
    float sunGain = PAL5_RIGID_BUMP ? 1.0 : mat.reflectance.y;
    vec3 lit = baseAmbient;
    vec3 specular = vec3(0.0);
    if (perFrameUbo.sunDir.w > 0.5) {
        vec3 lightDir = normalize(perFrameUbo.sunDir.xyz);
        float geomNdl = dot((rigidBump || PAL5_SKIN) ? fragNormal : geomNormal, lightDir);
        float mapNdl = dot(normal, lightDir);
        vec3 sunDiff = perFrameUbo.sunColor.rgb * (rigidBump || shadowedSkin ? 1.0 : 0.6);
        if (geomNdl > 0.0) {
            float visS = sunVisibility(fragWorldPos);
            float posMapNdl = max(mapNdl, 0.0);
            if (perFrameUbo.shadowParams.x > 0.5 && !shadowedSkin) {
                vec3 shadowAmbient = baseAmbient * 0.62;
                vec3 litLift = baseAmbient * 0.38 * clamp(posMapNdl * 4.0, 0.0, 1.0);
                lit = shadowAmbient + visS * (litLift + sunDiff * sunGain * posMapNdl);
            } else {
                lit += sunDiff * sunGain * posMapNdl * visS;
            }

            if (mapNdl > 0.0 && visS > 0.0) {
                vec3 viewPosition = (vec4(fragWorldPos, 1.0) * perFrameUbo.view).xyz;
                vec3 viewDir = rigidBump ? fragViewDirection : normalize(-viewPosition);
                if (PAL5_SKIN) {
                    viewDir = perFrameUbo.shadowParams.x > 0.5
                        ? normalize(fragViewDirection) : fragViewDirection;
                }
                vec3 viewLightDir = normalize((vec4(lightDir, 0.0) * perFrameUbo.view).xyz);
                vec3 viewNormal = (vec4(normal, 0.0) * perFrameUbo.view).xyz;
                if (!rigidBump && !PAL5_SKIN) {
                    viewNormal = normalize(viewNormal);
                }
                vec3 reflected = reflect(-viewLightDir, viewNormal);
                if (rigidBump || PAL5_SKIN) {
                    reflected = normalize(reflected);
                }
                float specScale = PAL5_SKIN || mat.reflectance.z > 0.0 ? mat.reflectance.z : 0.7;
                float shininess = PAL5_SKIN || mat.reflectance.w > 0.0 ? mat.reflectance.w : 32.0;
                if (rigidBump) {
                    specScale = mat.reflectance.x;
                    shininess = mat.reflectance.y;
                }
                float spec = pow(max(dot(reflected, viewDir), 0.0), shininess) * specScale;
                specular = sunDiff * spec * visS * specMask;
            }
        } else {
            // Back-facing branch of `normalmap.psh` / `normalmap_sm4p.psh`:
            // shadowed ambient base + normal-mapped micro-relief without shadow
            // lookup or specular glint.
            vec3 backAmbient = perFrameUbo.shadowParams.x > 0.5 && !shadowedSkin
                ? baseAmbient * 0.62 : baseAmbient;
            lit = backAmbient + sunDiff * sunGain * max(mapNdl, 0.0);
        }
    }

    if (shadowedSkin) {
        // The ordinary shadowed skin vertex program outputs zero RGB and material opacity.
        lit = min(lit, vec3(1.0));
    } else if (PAL5_SKIN) {
        lit = min(lit * mat.tint.rgb, vec3(1.0)) + fragPointLight;
    } else {
        lit = clamp(lit * mat.tint.rgb, 0.0, 1.0);
    }
    int count = PAL5_SKIN ? 0 : int(perFrameUbo.ambient.w);
    for (int i = 0; i < count; i++) {
        vec3 d = perFrameUbo.lightPos[i].xyz - fragWorldPos;
        float dist = length(d);
        vec3 L = dist > 0.0 ? d / dist : vec3(0.0, 1.0, 0.0);
        float ndl = max(dot(normal, L), 0.2);

        float outer = perFrameUbo.lightPos[i].w;
        float inner = perFrameUbo.lightColor[i].w;
        float atten = 1.0;
        if (outer < 1.0e18) {
            float edge0 = max(inner, outer * 0.85);
            atten = 1.0 - smoothstep(edge0, outer, dist);
        }
        lit += perFrameUbo.lightColor[i].rgb * ndl * atten;
    }

    vec3 rgb = PAL5_SKIN
        ? (diffuseSample.rgb * lit + specular) * outAlpha
        : diffuseSample.rgb * lit * mat.tint.a + specular * outAlpha;
    outColor = vec4(min(rgb, vec3(outAlpha)), outAlpha);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float depth = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float visibility = clamp(
            (perFrameUbo.fogParams.z - depth) /
                max(perFrameUbo.fogParams.z - perFrameUbo.fogParams.y, 1.0e-4),
            0.0,
            1.0
        );
        outColor.rgb = mix(
            perFrameUbo.fogColor.rgb * outColor.a,
            outColor.rgb,
            visibility
        );
    }
}
