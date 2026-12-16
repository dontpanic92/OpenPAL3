#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 animated water plane — fragment stage (`Shader/waterX2.psh`).
//
// Samples `Shader/wavesbump.tga` across the 4 scrolling octaves, reconstructs
// the animated wave normal, computes Fresnel reflection + sun/wave-crest glints
// (`WaveColor`), and blends translucently (`AlphaBlend`, premultiplied output)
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

layout(set = 2, binding = 0) uniform sampler2D texSampler[1];

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;        // xyz = WaterColor, w = fresnelBias
    vec4 misc;        // x = alphaTest, y = transScale, z = refrBump, w = fogExempt
    vec4 uv_xform;    // x = waveUvScale, y = waveSpeed
    vec4 reflectance; // xyz = WaveColor, w = reflBump
    vec4 emissive;
} mat;

layout(location = 0) in vec3 fragWorldPos;
layout(location = 1) in vec4 fragUv12;
layout(location = 2) in vec4 fragUv34;

layout(location = 0) out vec4 outColor;

void main() {
    // 4-octave normal sum from `wavesbump.tga` (Y-up: R -> X, B -> Y, G -> Z,
    // matching `waterX2.psh` `mad_pp r0.xyz, r1, 2, -4` + normalize).
    vec3 s0 = texture(texSampler[0], fragUv12.xy).rbg;
    vec3 s1 = texture(texSampler[0], fragUv12.zw).rbg;
    vec3 s2 = texture(texSampler[0], fragUv34.xy).rbg;
    vec3 s3 = texture(texSampler[0], fragUv34.zw).rbg;
    vec3 rawN = (s0 + s1 + s2 + s3) * 2.0 - 4.0;
    vec3 waveN = normalize(rawN);

    // Perturbed reflection normal scaled by `RerlBump`.
    float bumpStrength = clamp(mat.reflectance.w * 20.0, 0.25, 0.85);
    vec3 reflN = normalize(vec3(waveN.x * bumpStrength, max(waveN.y, 0.25), waveN.z * bumpStrength));

    vec3 viewPos = (vec4(fragWorldPos, 1.0) * perFrameUbo.view).xyz;
    vec3 viewDir = normalize(-viewPos);
    vec3 viewNormal = normalize((vec4(reflN, 0.0) * perFrameUbo.view).xyz);

    // Fresnel term (biased Schlick approximation, matching `waterX2.psh`).
    float ndotv = max(dot(viewDir, viewNormal), 0.0);
    float fresnelBias = clamp(mat.tint.w, 0.04, 0.45);
    float fresnel = clamp(mix(fresnelBias, 1.0, pow(1.0 - ndotv, 4.0)), 0.0, 1.0);

    // Water body tint (`WaterColor`) and wave reflection (`WaveColor`)
    // modulated by scene lighting and wave slope.
    vec3 waterColor = mat.tint.rgb;
    vec3 waveColor = mat.reflectance.rgb;
    vec3 sunCol = perFrameUbo.sunDir.w > 0.5 ? perFrameUbo.sunColor.rgb : vec3(0.8);
    vec3 sceneLight = perFrameUbo.ambient.rgb * 0.55 + sunCol * 0.45;
    vec3 bodyCol = waterColor * sceneLight * 1.45;

    float rippleShade = 0.72 + 0.40 * clamp(waveN.x * 0.75 + waveN.z * 0.75, -1.0, 1.0);
    vec3 reflCol = mix(waterColor * 1.15, waveColor * sceneLight * 1.10, 0.55) * rippleShade;

    // Sun specular glints + `waterX2.psh` high-exponent crest sparkle.
    vec3 specCol = vec3(0.0);
    if (perFrameUbo.sunDir.w > 0.5) {
        vec3 viewLightDir = normalize((vec4(normalize(perFrameUbo.sunDir.xyz), 0.0) * perFrameUbo.view).xyz);
        vec3 halfVec = normalize(viewLightDir + viewDir);
        float spec = pow(max(dot(viewNormal, halfVec), 0.0), 128.0);
        // Crest sparkle from `waterX2.psh`: sharp wave peaks catch sky/sun light.
        float crest = pow(clamp(waveN.y * reflN.y, 0.0, 1.0), 24.0) * 0.25;
        specCol = (waveColor * 0.5 + vec3(0.5)) * sunCol * (spec * 1.25 + crest * fresnel);
    }

    vec3 surfaceRgb = mix(bodyCol, reflCol, fresnel * 0.80) + specCol;
    float transScale = clamp(mat.misc.y, 0.25, 0.95);
    float specAlpha = clamp(max(specCol.r, max(specCol.g, specCol.b)), 0.0, 0.35);
    float outAlpha = clamp(mix(transScale * 0.55, min(transScale * 1.05, 0.84), fresnel) + specAlpha, 0.0, 0.92);

    // Premultiplied alpha output for `BlendMode::AlphaBlend`.
    outColor = vec4(surfaceRgb * outAlpha, outAlpha);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float depth = -viewPos.z;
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
