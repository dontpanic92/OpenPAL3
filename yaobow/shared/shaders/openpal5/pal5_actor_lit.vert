#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : require
#include "tree_wind.glsl"
#include "pal5_point_light.glsl"
#ifdef PAL5_WEIGHTED_SKIN
#include "pal5_weighted_skin.glsl"
#endif

layout(constant_id = 5) const bool VERTEX_GLOSS = false;
layout(constant_id = 6) const bool PAL5_SKIN = false;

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
    vec4 pal3FogParams;
    vec4 pal3FogColor;
    vec4 grassColor;
    vec4 waterTime;
    vec4 pal5StaticGlossLift;
    vec4 pal5SkinLighting;
    vec4 pal5PrelitAmbient;
    vec4 pal5PrelitSun;
    vec4 pal5Unshadowed;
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
layout(location = 4) out vec4 fragPointAndNdl;
layout(location = 5) out vec3 fragDiffuse;
layout(location = 6) out vec3 fragGloss;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec3 posedPosition = position;
    vec3 posedNormal = normal;
#ifdef PAL5_WEIGHTED_SKIN
    pal5WeightedSkin(perInstanceUbo.skinPaletteRange.x, perInstanceUbo.skinPaletteRange.y,
                    position, normal, posedPosition, posedNormal);
#endif
    // Radiance uses the row-vector convention (`v * M`), so the world
    // position is `position * model` and direction vectors transform by the
    // upper-left 3x3 as `n * mat3(model)`.
    vec4 world = vec4(posedPosition, 1.0) * perInstanceUbo.model;
    world.xyz += treeWindCorrection(world.xyz);
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;

    fragWorldPos = world.xyz;
    fragNormal = normalize(posedNormal * mat3(perInstanceUbo.model));
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;

    if (VERTEX_GLOSS || PAL5_SKIN) {
        bool shadowed = perFrameUbo.shadowParams.x > 0.5 && perFrameUbo.sunDir.w > 0.5;
        bool nativeUnshadowed = !shadowed && perFrameUbo.pal5Unshadowed.w > 0.5;
        bool authoredHarborGloss = VERTEX_GLOSS && perFrameUbo.pal5StaticGlossLift.w > 0.5;
        bool skinAmbientOverride = PAL5_SKIN && mat.skinAmbient.w < 0.0 && perFrameUbo.pal5SkinLighting.y > 0.5;
        float ambientMix = perFrameUbo.pal5SkinLighting.x;
        vec3 base = skinAmbientOverride
            ? ambientMix * mat.skinAmbient.rgb + max(1.0 - ambientMix, 0.0) * perFrameUbo.ambient.rgb
            : perFrameUbo.ambient.rgb;
        if (nativeUnshadowed && PAL5_SKIN && !skinAmbientOverride) {
            base *= perFrameUbo.pal5Unshadowed.y;
        }
        if (authoredHarborGloss) {
            // The harbor vertex programs use raw ambient whether or not an atlas is bound.
            base += perFrameUbo.pal5StaticGlossLift.rgb;
        }
        float ndl = 0.0;
        float phong = 0.0;
        if (perFrameUbo.sunDir.w > 0.5) {
            vec3 sun = normalize(perFrameUbo.sunDir.xyz);
            ndl = dot(fragNormal, sun);
            base += perFrameUbo.sunColor.rgb * ((nativeUnshadowed || authoredHarborGloss ? 1.0 : 0.6) * max(ndl, 0.0));
            if (VERTEX_GLOSS && ndl > 0.0) {
                vec3 viewPos = (world * perFrameUbo.view).xyz;
                vec3 reflected = reflect(-sun, fragNormal) * mat3(perFrameUbo.view);
                phong = pow(max(dot(reflected, normalize(-viewPos)), 0.0), 32.0);
            }
        }

        vec3 points = vec3(0.0);
        int count = int(perFrameUbo.ambient.w);
        for (int i = 0; i < count; ++i) {
            points += pal5PointLight(fragNormal, world.xyz, perFrameUbo.lightPos[i], perFrameUbo.lightColor[i].rgb);
        }

        fragPointAndNdl = vec4(points, ndl);
        if (PAL5_SKIN) {
            // The unshadowed skin pass clamps the tinted sum at each vertex.
            // CSM instead interpolates signed N.L and untinted local light.
            fragDiffuse = clamp((base + points) * mat.tint.rgb, 0.0, 1.0);
            return;
        }
        // The unshadowed point-light variant takes overbright from the
        // point sum; the no-point and CSM variants use ambient plus sun.
        vec3 excess = max((count > 0 && !shadowed ? points : base) - vec3(1.0), vec3(0.0));
        float gain = nativeUnshadowed ? perFrameUbo.pal5Unshadowed.x : (authoredHarborGloss ? 0.5 : 0.3);
        vec3 gloss = (excess + phong) * perFrameUbo.sunColor.rgb * gain;
        fragGloss = shadowed ? gloss : clamp(gloss, 0.0, 1.0);
        fragDiffuse = clamp(base * mat.tint.rgb, 0.0, 1.0);
    } else if (mat.misc.z > 0.5) {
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
