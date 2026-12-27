#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : require
#include "tree_wind.glsl"

// Alpha-tested variant of the directional shadow-map depth pass.
//
// Same as `shadow_depth.vert` but forwards the vertex TEXCOORD so the
// fragment stage can sample the caster's opacity and `discard` cutout
// texels. Used for cutout (`AlphaTest`) casters — tree-leaf cards, grass —
// so their shadows take the textured silhouette instead of a solid quad.
// POSITION stays at location 0 / offset 0 like every caster; TEXCOORD is at
// location 1 (the pipeline supplies its per-program byte offset).
layout(constant_id = 0) const bool GRASS_WIND = false;
layout(constant_id = 1) const bool TRANSFORM_UV = false;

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

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(push_constant) uniform PushConsts {
    uint cascade;
#ifdef FIRST_JOINT_SHADOW
    uint paletteBase;
    uint jointCount;
#endif
} pc;

#ifdef FIRST_JOINT_SHADOW
#include "first_joint_shadow.glsl"
#endif
layout(location = 0) in vec3 position;
layout(location = 1) in vec2 texcoord;
layout(location = 2) in float windWeight;

layout(location = 0) out vec2 fragTexCoord;

void main() {
    fragTexCoord = TRANSFORM_UV ? texcoord * mat.uv_xform.xy + mat.uv_xform.zw : texcoord;
    vec3 posed = position;
#ifdef FIRST_JOINT_SHADOW
    posed = firstJointShadowPosition(position);
#endif
    vec4 world = vec4(posed, 1.0) * perInstanceUbo.model;
    world.xyz += treeWindCorrection(world.xyz);
    if (GRASS_WIND && texcoord.y < 0.2) {
        float phase = perFrameUbo.timeParams.x * mat.uv_xform.y;
        world.xz += vec2(cos(phase) * mat.uv_xform.x * clamp(windWeight, 0.0, 1.0));
    }
    gl_Position = world * perFrameUbo.lightViewProj[pc.cascade];
}
