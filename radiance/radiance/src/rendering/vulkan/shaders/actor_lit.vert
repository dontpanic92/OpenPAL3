#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : require
#include "tree_wind.glsl"

// Per-frame UBO. Mirrors `actor_lit.frag` and the GPU-side
// `PerFrameUniformBuffer`: `view`/`proj` plus the scene lighting environment
// (`ambient.w` = active light count). Existing unlit shaders declare only the
// `view`/`proj` prefix of this block, which is layout-compatible (the extra
// trailing members live in the same backing buffer).
layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;            // rgb = ambient color, w = light count
    vec4 lightPos[16];       // xyz = world position
    vec4 lightColor[16];     // rgb = color
    vec4 sunDir;
    vec4 sunColor;
    mat4 lightViewProj[3];
    vec4 cascadeSplits;
    vec4 shadowParams;
    vec4 fogColor;
    vec4 fogParams;
    vec4 timeParams;
} perFrameUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 reflectance;
    vec4 skinAmbient;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec3 fragNormal;
layout(location = 5) out vec3 fragDiffuse;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    // Radiance uses the row-vector convention (`v * M`), so the world
    // position is `position * model` and direction vectors transform by the
    // upper-left 3x3 as `n * mat3(model)`.
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    world.xyz += treeWindCorrection(world.xyz);
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;

    fragWorldPos = world.xyz;
    fragNormal = normalize(normal * mat3(perInstanceUbo.model));
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;

    if (mat.misc.z > 0.5) {
        // The retail tree shaders clamp ambient and direct light separately
        // at the vertices. Only the high tier uses crown and vertex normals.
        vec3 ambient = clamp(perFrameUbo.ambient.rgb * mat.tint.rgb, 0.0, 1.0);
        vec3 diffuse = vec3(0.0);
        if (perFrameUbo.sunDir.w > 0.5) {
            vec4 crown = perInstanceUbo.crownDirection;
            float exposure = 0.5;
            if (crown.w < 0.5) {
                vec3 sun = normalize(perFrameUbo.sunDir.xyz);
                exposure = 0.5 * (max(dot(crown.xyz, sun), 0.0) + max(dot(fragNormal, sun), 0.0));
            }
            diffuse = clamp(perFrameUbo.sunColor.rgb * 0.6 * exposure, 0.0, 1.0);
        }
        fragDiffuse = ambient + diffuse;
    }
}
