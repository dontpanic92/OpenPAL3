#version 450
#extension GL_ARB_separate_shader_objects : enable

// Single-texture POL: geom_t draws a depth-writing coverage pass followed by
// a strictly depth-tested blend pass.
//
// NOTE: kept in a conservative GLSL subset (separate structured discard
// checks, no ternary on a specialization constant); the OHOS GPU driver
// shader compiler (libbishenggpucompiler) crashes on the previous form.

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(constant_id = 1) const bool ALPHA_BLEND = false;

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;            // rgb = ambient color, w = light count
    vec4 lightPos[16];       // xyz = world position, w = outer range
    vec4 lightColor[16];     // rgb = color, w = inner range
    vec4 sunDir;
    vec4 sunColor;
    mat4 lightViewProj[3];
    vec4 cascadeSplits;
    vec4 shadowParams;
    vec4 fogColor;           // rgb = linear fog color
    vec4 fogParams;          // x = enabled, y = start depth, z = end depth
    vec4 timeParams;
    vec4 pal3FogParams;
    vec4 pal3FogColor;
} perFrameUbo;

layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;               // x = alpha_ref (when ALPHA_TEST), w = fog_exempt
    vec4 uv_xform;
} mat;

layout(location = 0) in vec2 fragTexCoord;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in vec4 fragColor;
layout(location = 3) in float fogVisibility;

layout(location = 0) out vec4 outColor;

void main() {
    vec4 color = texture(texSampler, fragTexCoord) * fragColor;
    if (ALPHA_TEST && color.a < mat.misc.x) {
        discard;
    }
    if (ALPHA_BLEND && color.a <= 0.0) {
        discard;
    }

    // Linear distance fog, matching the shared shaders' eye-space fog.
    if (perFrameUbo.pal3FogParams.x > 0.0 && mat.misc.w < 0.5) {
        color.rgb = mix(perFrameUbo.pal3FogColor.rgb, color.rgb, fogVisibility);
    } else if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float dist = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - dist) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        color.rgb = mix(perFrameUbo.fogColor.rgb, color.rgb, vis);
    }

    vec3 rgb = color.rgb;
    if (ALPHA_BLEND) {
        rgb *= color.a;
    }
    outColor = vec4(rgb, color.a);
}
