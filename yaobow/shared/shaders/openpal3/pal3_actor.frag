#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL3-specific actor (skin) shader — fragment stage. The lighting is computed
// per-vertex in `pal3_actor.vert` (faithful to the original `vs_1_1`
// skin_1L/skin_2L.gbf Gouraud model); this stage only performs the texture
// combine the original effect script declares:
//
//   ColorOp[0] = Modulate; ColorArg1 = TEXTURE; ColorArg2 = CURRENT(=diffuse)
//   AlphaOp[0] = Modulate; AlphaArg1 = TEXTURE; AlphaArg2 = CURRENT
//
// i.e. finalPixel = texture * interpolatedVertexColor. Computing the Lambert
// term per-vertex (not per-pixel) is what gives the original its flat, evenly
// lit characters.

layout(constant_id = 0) const bool ALPHA_TEST = true;
layout(constant_id = 1) const bool ALPHA_BLEND = false;
layout(constant_id = 9) const int ACTOR_ALPHA_REF = 0;
layout(constant_id = 11) const bool OPAQUE_ACTOR_STRAIGHT_RGB = false;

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
layout(location = 2) in vec3 fragColor;   // per-vertex Gouraud color (clamped)
layout(location = 3) in float fogVisibility;

layout(location = 0) out vec4 outColor;

void main() {
    vec4 sampled = texture(texSampler, fragTexCoord);
    float alpha = sampled.a * mat.tint.a;
    if (ACTOR_ALPHA_REF != 0) {
        int alpha8 = int(clamp(alpha, 0.0, 1.0) * 255.0 + 0.5);
        if (ACTOR_ALPHA_REF > 0 ? alpha8 < ACTOR_ALPHA_REF : alpha8 == 0) {
            discard;
        }
    } else if (ALPHA_TEST && sampled.a < mat.misc.x) {
        discard;
    }

    // Ordinary MV3/MSH and coverage replace RGB; blended draws premultiply.
    bool replaceRgb = ACTOR_ALPHA_REF > 0
        || (OPAQUE_ACTOR_STRAIGHT_RGB && !ALPHA_TEST && !ALPHA_BLEND && ACTOR_ALPHA_REF == 0);
    float rgbAlpha = replaceRgb ? 1.0 : alpha;
    vec3 rgb = sampled.rgb * fragColor * mat.tint.rgb * rgbAlpha;
    outColor = vec4(rgb, alpha);

    // Linear distance fog, matching the shared shaders' eye-space fog.
    if (perFrameUbo.pal3FogParams.x > 0.0 && mat.misc.w < 0.5) {
        outColor.rgb = mix(perFrameUbo.pal3FogColor.rgb * rgbAlpha, outColor.rgb, fogVisibility);
    } else if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float dist = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float fStart = perFrameUbo.fogParams.y;
        float fEnd = perFrameUbo.fogParams.z;
        float vis = clamp((fEnd - dist) / max(fEnd - fStart, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(perFrameUbo.fogColor.rgb * rgbAlpha, outColor.rgb, vis);
    }
}
