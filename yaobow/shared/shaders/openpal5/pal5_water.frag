#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 animated water plane — fragment stage (`Shader/waterX2.psh`).
//
// Samples `Shader/wavesbump.tga` across the 4 scrolling octaves, reconstructs
// the animated wave normal, computes Fresnel reflection + sun/wave-crest glints
// (`WaveColor`), and blends translucently
// so underwater terrain and rocks show through at steeper view angles.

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
} perFrameUbo;

layout(set = 0, binding = 2) uniform sampler2D waterReflectionMap;
layout(set = 0, binding = 3) uniform sampler2D waterRefractionMap;
layout(set = 2, binding = 0) uniform sampler2D texSampler[2];
layout(constant_id = 8) const bool WATER_MASK = false;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;        // xyz = WaterColor, w = fresnelBias
    vec4 misc;        // x = has coverage mask, y = transScale, z = refrBump, w = fogExempt
    vec4 uv_xform;    // x = waveUvScale, y = waveSpeed
    vec4 reflectance; // xyz = WaveColor, w = reflBump
    vec4 emissive;    // xyz = sun glint color, w = wave profile
} mat;

layout(location = 0) in vec3 fragWorldPos;
layout(location = 1) in vec4 fragUv12;
layout(location = 2) in vec4 fragUv34;
layout(location = 3) in vec4 fragClipPos;
layout(location = 4) in vec2 fragMaskUv;
layout(location = 5) in float fragPrelightAlpha;
layout(location = 6) in vec3 fragLocalToEye;

layout(location = 0) out vec4 outColor;

vec4 outputWater(vec3 color, float alpha, float eyeDepth, bool straightAlpha) {
    float rgbScale = straightAlpha ? 1.0 : alpha;
    color *= rgbScale;
    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float visibility = clamp(
            (perFrameUbo.fogParams.z - eyeDepth) /
                max(perFrameUbo.fogParams.z - perFrameUbo.fogParams.y, 1.0e-4),
            0.0,
            1.0
        );
        color = mix(perFrameUbo.fogColor.rgb * rgbScale, color, visibility);
    }
    return vec4(color, alpha);
}

void main() {
    if (WATER_MASK) {
        outColor = vec4(0.0);
        return;
    }
    bool originalLow = mat.emissive.w <= 0.0 && mat.emissive.x > 0.5
        && textureSize(waterReflectionMap, 0).x > 1;
    bool harborLow = mat.emissive.w > 4.5;
    vec3 viewPos = (vec4(fragWorldPos, 1.0) * perFrameUbo.view).xyz;
    vec2 screenUv = fragClipPos.xy / max(fragClipPos.w, 1e-4) * 0.5 + 0.5;
    if ((originalLow || harborLow) && textureSize(waterRefractionMap, 0).x > 1) {
        // Both retail low shaders use one bump tap and no shoreline mask.
        vec2 bumpUv = originalLow ? fragLocalToEye.xy : fragUv12.xy;
        vec2 bump = texture(texSampler[0], bumpUv).rg * 0.5 - 1.0;
        vec2 distortedUv = screenUv + bump * 0.02;
        vec3 base = texture(waterRefractionMap, screenUv).rgb;
        vec4 distorted = texture(waterRefractionMap, distortedUv);
        vec3 refracted = mix(distorted.rgb, base, distorted.a);
        vec2 reflectionUv = vec2(distortedUv.x, 1.0 - distortedUv.y);
        vec3 reflected = texture(waterReflectionMap, reflectionUv).rgb * mat.tint.rgb;
        vec3 surface = mix(refracted, reflected, 0.5);
        outColor = originalLow ? vec4(surface, 1.0) : outputWater(surface, 1.0, -viewPos.z, true);
        return;
    }
    // Four-octave normal sum from wavesbump.tga (Y-up: R -> X, B -> Y, G -> Z).
    vec3 s0 = texture(texSampler[0], fragUv12.xy).rbg;
    vec3 s1 = texture(texSampler[0], fragUv12.zw).rbg;
    vec3 s2 = texture(texSampler[0], fragUv34.xy).rbg;
    vec3 s3 = texture(texSampler[0], fragUv34.zw).rbg;
    bool prequel = mat.emissive.w > 0.5;
    bool authoredPrequel = mat.emissive.w > 1.5;
    bool harbor = mat.emissive.w > 2.5;
    vec3 rawN = s0 + s1 + s2 + s3;
    rawN.xz = rawN.xz * 2.0 - 4.0;
    // Prequel decodes the slope channels but leaves the summed height channel intact.
    if (!prequel) {
        rawN.y = rawN.y * 2.0 - 4.0;
    }
    vec3 waveN = normalize(rawN);

    vec3 viewDir = normalize(-viewPos);
    vec3 upView = (vec4(0.0, 1.0, 0.0, 0.0) * perFrameUbo.view).xyz;
    float glintVisibility = prequel ? clamp(dot(viewDir, upView) * 5.0, 0.0, 1.0) : 1.0;
    if (harbor && mat.misc.x > 0.5 && textureSize(waterRefractionMap, 0).x > 1) {
        vec3 base = texture(waterRefractionMap, screenUv).rgb;
        vec4 distorted = texture(waterRefractionMap, screenUv + waveN.xz * mat.reflectance.w);
        vec3 refracted = mix(base, distorted.rgb,
            (1.0 - distorted.a) * clamp(2.0 * fragPrelightAlpha, 0.0, 1.0));
        // The mirrored camera keeps +Y up, so its raster is vertically reversed
        // relative to the main camera at the water plane.
        vec2 reflectionUv = screenUv + (waveN.xz + vec2(-0.1, 0.15)) * mat.misc.z;
        reflectionUv.y = 1.0 - reflectionUv.y;
        vec3 reflected = texture(waterReflectionMap, reflectionUv).rgb;
        // Retail c7 rotates +Z about +Y by the water's runtime angle, then
        // negates it. The stock title plane leaves that angle at zero.
        vec3 halfVector = normalize(normalize(fragLocalToEye) + vec3(0.0, 0.0, -1.0));
        float crest = pow(clamp(waveN.y, 0.0, 1.0), 128.0);
        float specular = pow(clamp(dot(waveN, halfVector), 0.0, 1.0), 128.0);
        vec3 glint = mat.tint.rgb * crest + mat.emissive.rgb * specular;
        float alpha = texture(texSampler[1], fragMaskUv).r;
        vec3 surface = (mix(refracted, reflected, 0.5) + fragPrelightAlpha * glint)
            * mat.reflectance.rgb;
        outColor = outputWater(surface, alpha, -viewPos.z, true);
        return;
    }

    // Perturbed reflection normal scaled by `RerlBump`.
    float reflBump = clamp(mat.reflectance.w, 0.008, 0.12);
    float bumpStrength = clamp(reflBump * 22.0, 0.40, 1.15);
    vec3 reflN = normalize(vec3(waveN.x * bumpStrength, max(waveN.y, 0.35), waveN.z * bumpStrength));

    float eyeDepth = max(-viewPos.z, 1.0);
    vec3 viewNormal = normalize((vec4(reflN, 0.0) * perFrameUbo.view).xyz);
    if (prequel) {
        viewNormal = normalize(mix(upView, viewNormal, glintVisibility));
    }

    // Fresnel term (biased Schlick approximation, matching `waterX2.psh`).
    float ndotv = max(dot(viewDir, viewNormal), 0.0);
    float fresnelBias = clamp(mat.tint.w, 0.08, 0.50);
    float fresnel = clamp(mix(fresnelBias, 1.0, pow(1.0 - ndotv, 2.5)), 0.0, 1.0);

    // `waterX2.psh` depth attenuation: `transScale` is in world units (60..300),
    // `depthFactor = saturate(transScale / eyeDepth)`.
    float transScale = max(mat.misc.y, 1.0);
    float depthFactor = clamp(transScale / eyeDepth, 0.0, 1.0);

    // Water body tint (`WaterColor`) + deep teal (`(0.0, 0.1, 0.125)` -> `(0.0, 0.1, 0.2)`
    // from `waterX2.psh` c0/c1) modulated by scene lighting.
    vec3 waterColor = mat.tint.rgb;
    vec3 waveColor = mat.reflectance.rgb;
    vec3 sunCol = perFrameUbo.sunDir.w > 0.5 ? perFrameUbo.sunColor.rgb : vec3(0.8);
    vec3 sceneLight = perFrameUbo.ambient.rgb * 0.55 + sunCol * 0.45;
    vec3 deepTeal = mix(vec3(0.0, 0.10, 0.125), vec3(0.0, 0.10, 0.20), fresnel);
    vec3 bodyCol = mix(deepTeal, waterColor * sceneLight * 1.15, depthFactor);

    // Planar reflection from `waterReflectionMap` (`set = 0, binding = 2`),
    // perturbed by `waveN.xz * reflBump`. Alpha == 0 indicates the 1x1 dummy
    // texture (e.g. offscreen editor target) -> fall back to procedural ripple tint.
    float distortion = prequel ? mat.reflectance.w : reflBump * 1.8;
    vec2 slopes = authoredPrequel ? vec2(waveN.x, -waveN.z) : waveN.xz;
    vec2 reflUv = vec2(screenUv.x, 1.0 - screenUv.y) + slopes * distortion;
    vec4 reflSample = texture(waterReflectionMap, clamp(reflUv, 0.002, 0.998));

    float rippleShade = 0.86 + 0.28 * glintVisibility * clamp(waveN.x * 0.85 + waveN.z * 0.85, -1.0, 1.0);
    vec3 fallbackRefl = mix(waterColor * 1.10, waveColor * sceneLight * 1.10, 0.55) * rippleShade;
    vec3 reflCol = reflSample.a > 0.5
        ? reflSample.rgb * mix(vec3(1.0), waveColor, 0.15) * rippleShade
        : fallbackRefl;

    // Sun specular glints + `waterX2.psh` high-exponent crest sparkle.
    vec3 crestTint = authoredPrequel ? waterColor : waveColor * clamp(mat.misc.y, 0.0, 1.0);
    vec3 specCol = prequel
        ? crestTint * pow(clamp(waveN.y, 0.0, 1.0), 128.0)
        : vec3(0.0);
    if (perFrameUbo.sunDir.w > 0.5) {
        vec3 viewLightDir = normalize((vec4(normalize(perFrameUbo.sunDir.xyz), 0.0) * perFrameUbo.view).xyz);
        vec3 halfVec = normalize(viewLightDir + viewDir);
        float spec = pow(max(dot(viewNormal, halfVec), 0.0), 160.0);
        float crest = pow(clamp(waveN.y * reflN.y, 0.0, 1.0), 28.0) * 0.28;
        if (prequel) {
            vec3 waveViewNormal = (vec4(waveN, 0.0) * perFrameUbo.view).xyz;
            vec3 specTint = authoredPrequel ? mat.emissive.rgb : sunCol;
            specCol += specTint * pow(max(dot(waveViewNormal, halfVec), 0.0), 128.0);
        } else {
            specCol = (waveColor * 0.4 + vec3(0.6)) * sunCol * (spec * 1.65 + crest * fresnel);
        }
    }
    if (prequel) {
        specCol *= glintVisibility * (authoredPrequel ? vec3(1.0) : waterColor);
    }

    vec3 surfaceRgb = mix(bodyCol, reflCol, clamp(fresnel * 1.05, 0.0, 0.92)) + specCol;
    float specAlpha = clamp(max(specCol.r, max(specCol.g, specCol.b)), 0.0, 0.40);
    float baseAlpha = mix(0.76, 0.34, depthFactor);
    float outAlpha = clamp(mix(baseAlpha, 0.90, fresnel) + specAlpha, 0.0, 0.95);
    if (authoredPrequel) {
        surfaceRgb *= waveColor;
        if (mat.misc.x > 0.5) {
            outAlpha = texture(texSampler[1], fragMaskUv).r;
        }
    }

    // Premultiplied alpha output for `BlendMode::AlphaBlend`.
    outColor = outputWater(surfaceRgb, outAlpha, -viewPos.z, harbor);
}
