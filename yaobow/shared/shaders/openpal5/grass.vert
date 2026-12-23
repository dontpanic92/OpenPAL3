#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 grass-wind — vertex stage.
//
// Authored atlas UVs are forwarded unchanged. The material carries speed
// and displacement from the map block; the second UV carries card weights.
//
// The full per-frame UBO prefix is declared so `timeParams` (appended after
// `fogParams`) lands at the correct std140 offset.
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
    vec4 timeParams;         // x = elapsed seconds
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} perInstanceUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;               // z = use static vertices when unshadowed
    vec4 uv_xform;           // x = wind strength, y = wind speed
} mat;

layout(location = 0) in vec3 position;
layout(location = 2) in vec2 inTexCoord;    // atlas UV
layout(location = 3) in vec2 inTexCoord2;   // x = wind weight, y = coverage

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out float fragCoverage;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;

    float tipWeight = clamp(inTexCoord2.x, 0.0, 1.0);
    float strength = mat.uv_xform.x;
    float speed = mat.uv_xform.y;
    float t = perFrameUbo.timeParams.x;

    // Both non-shadow tiers use the single-texture pixel shader. Only the
    // vertex shader changes; the shadowed tier always moves with the wind.
    bool sway = mat.misc.z < 0.5 || perFrameUbo.shadowParams.x > 0.5;
    if (sway && inTexCoord.y < 0.2) {
        world.xz += vec2(cos(t * speed) * strength * tipWeight);
    }

    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;
    fragWorldPos = world.xyz;
    fragTexCoord = inTexCoord;
    fragCoverage = inTexCoord2.y;
}
