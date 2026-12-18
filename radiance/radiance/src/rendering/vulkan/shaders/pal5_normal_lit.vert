#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : require
#include "tree_wind.glsl"
layout(constant_id = 2) const bool TITLE_LIGHTING = false;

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
} perFrameUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 reflectance;
    vec4 emissive;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 3) in vec3 tangent;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec3 fragNormal;
layout(location = 3) out vec3 fragTangent;
layout(location = 4) out vec3 fragBitangent;
layout(location = 5) out vec3 fragViewDirection;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0.0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    world.xyz += treeWindCorrection(world.xyz);
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;
    fragWorldPos = world.xyz;
    fragNormal = normalize(normal * mat3(perInstanceUbo.model));
    fragTangent = normalize(tangent * mat3(perInstanceUbo.model));
    fragBitangent = vec3(0);
    fragViewDirection = vec3(0);
    if (TITLE_LIGHTING) {
        fragTangent = normalize(cross(-perFrameUbo.sunDir.xyz, fragNormal));
        fragBitangent = normalize(cross(fragNormal, fragTangent));
        fragViewDirection = normalize(-(world * perFrameUbo.view).xyz);
    }
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;
}
