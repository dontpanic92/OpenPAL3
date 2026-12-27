#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : require
#include "tree_wind.glsl"

// Directional shadow-map depth pass.
//
// Writes only depth from the sun's point of view. Shares set 0 (the
// per-frame UBO) and set 1 (the per-instance model matrix) with the main
// scene pipelines so the same descriptor sets stay bound, and reads only the
// vertex POSITION attribute (location 0, offset 0) — every caster program
// keeps POSITION first, so a single attribute layout works for all of them
// (only the binding stride differs, which the pipeline supplies per program).
//
// The UBO block must mirror `PerFrameUniformBuffer` up to `lightViewProj` so
// std140 offsets line up; trailing members the depth pass never reads are
// still declared to keep that layout exact. `lightViewProj` already folds in
// the Vulkan clip (Y-flip + [0,1] depth) remap, so no separate `clip`
// multiply is needed here.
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
} perFrameUbo;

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

void main() {
    // Row-vector convention (`v * M`), matching the scene vertex shaders.
    vec3 posed = position;
#ifdef FIRST_JOINT_SHADOW
    posed = firstJointShadowPosition(position);
#endif
    vec4 world = vec4(posed, 1.0) * perInstanceUbo.model;
    world.xyz += treeWindCorrection(world.xyz);
    gl_Position = world * perFrameUbo.lightViewProj[pc.cascade];
}
