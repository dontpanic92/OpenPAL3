#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 animated water plane — vertex stage (`Shader/waterX2.vsh`).
//
// Computes four scrolling world-XZ UV octaves from `perFrameUbo.waterTime.x`,
// `wave_uv_scale = mat.uv_xform.x`, and `wave_speed = mat.uv_xform.y`.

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
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} perInstanceUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;        // xyz = WaterColor, w = fresnelBias
    vec4 misc;        // x = alphaTest, y = transScale, z = refrBump, w = fogExempt
    vec4 uv_xform;    // x = waveUvScale, y = waveSpeed
    vec4 reflectance; // xyz = WaveColor, w = reflBump
    vec4 emissive;    // xyz = sun glint color, w = wave profile
} mat;

layout(location = 0) in vec3 position;
layout(location = 2) in vec2 inTexCoord;
layout(location = 4) in uint prelightColor;

layout(location = 0) out vec3 fragWorldPos;
layout(location = 1) out vec4 fragUv12; // xy = octave 1, zw = octave 2
layout(location = 2) out vec4 fragUv34; // xy = octave 3, zw = octave 4
layout(location = 3) out vec4 fragClipPos;
layout(location = 4) out vec2 fragMaskUv;
layout(location = 5) out float fragPrelightAlpha;
layout(location = 6) out vec3 fragLocalToEye; // xy holds the original low-tier bump UV

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0.0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    vec4 clipPos = world * perFrameUbo.view * perFrameUbo.proj * clip;
    gl_Position = clipPos;
    fragWorldPos = world.xyz;
    fragClipPos = clipPos;
    fragMaskUv = inTexCoord;
    fragPrelightAlpha = float(prelightColor >> 24u) / 255.0;
    fragLocalToEye = mat.emissive.w > 2.5
        ? (vec4(0.0, 0.0, 0.0, 1.0) * inverse(perInstanceUbo.model * perFrameUbo.view)).xyz - position
        : vec3(0.0);
    if (mat.emissive.w <= 0.0 && mat.emissive.x > 0.5) {
        // Original low tier uses just the first, local-space tap.
        float clock = perFrameUbo.waterTime.x * 0.01;
        float scroll = sign(clock) * fract(abs(clock)) * mat.misc.z;
        fragLocalToEye.xy = position.xz * mat.reflectance.w + vec2(200.0 * scroll, 0.0);
    }

    float uvScale = mat.uv_xform.x;
    float speed = mat.uv_xform.y;
    // Match `waterX2.vsh`: world XZ * wave_uv_scale (e.g. 0.01 -> 1 tile per
    // 100 world units) with 4 scrolling octaves (1x, 2x, 4x, 8x).
    float t = perFrameUbo.waterTime.x * speed;
    bool authoredMesh = mat.emissive.w >= 2.5;
    vec2 baseUv = (authoredMesh ? position.xz : world.xz) * uvScale;
    if (mat.emissive.w > 0.5) {
        // Retail scales seconds by 0.01, then multiplies by 200/400/200/100.
        // Fold those factors together; octaves 1 and 3 share the offset.
        fragUv12 = vec4(baseUv + vec2(2.0 * t, 0.0), baseUv * 2.0 + vec2(4.0 * t, 0.0));
        fragUv34 = vec4(baseUv * 4.0 + vec2(2.0 * t, 0.0), baseUv * 8.0 + vec2(t, 0.0));
        return;
    }
    fragUv12.xy = baseUv + vec2(t * 0.20, t * 0.02);
    fragUv12.zw = baseUv * 2.0 + vec2(t * 0.40, -t * 0.03);
    fragUv34.xy = baseUv * 4.0 + vec2(-t * 0.20, t * 0.05);
    fragUv34.zw = baseUv * 8.0 + vec2(t * 0.10, t * 0.04);
}
