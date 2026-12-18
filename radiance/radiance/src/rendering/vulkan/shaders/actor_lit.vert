#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(constant_id = 5) const bool VERTEX_GLOSS = false;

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
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
    vec4 pal3LightData[8];
    vec4 crownDirection;
} perInstanceUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec3 fragNormal;
layout(location = 3) flat out vec3 fragCrownDirection;
layout(location = 4) out vec4 fragPointAndNdl;
layout(location = 5) out vec3 fragDiffuse;
layout(location = 6) out vec3 fragGloss;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    // Radiance uses the row-vector convention (`v * M`), so the world
    // position is `position * model` and direction vectors transform by the
    // upper-left 3x3 as `n * mat3(model)`.
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;

    fragWorldPos = world.xyz;
    fragNormal = normalize(normal * mat3(perInstanceUbo.model));
    fragCrownDirection = perInstanceUbo.crownDirection.xyz;
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;

    if (VERTEX_GLOSS) {
        vec3 base = perFrameUbo.ambient.rgb;
        float ndl = 0.0;
        float phong = 0.0;
        if (perFrameUbo.sunDir.w > 0.5) {
            vec3 sun = normalize(perFrameUbo.sunDir.xyz);
            ndl = dot(fragNormal, sun);
            base += perFrameUbo.sunColor.rgb * (0.6 * max(ndl, 0.0));
            if (ndl > 0.0) {
                vec3 viewPos = (world * perFrameUbo.view).xyz;
                vec3 reflected = reflect(-sun, fragNormal) * mat3(perFrameUbo.view);
                phong = pow(max(dot(reflected, normalize(-viewPos)), 0.0), 32.0);
            }
        }

        vec3 points = vec3(0.0);
        int count = int(perFrameUbo.ambient.w);
        for (int i = 0; i < count; ++i) {
            vec3 delta = perFrameUbo.lightPos[i].xyz - world.xyz;
            float dist = length(delta);
            vec3 dir = dist > 0.0 ? delta / dist : vec3(0.0, 1.0, 0.0);
            float outer = perFrameUbo.lightPos[i].w;
            float inner = perFrameUbo.lightColor[i].w;
            float atten = outer < 1.0e18
                ? 1.0 - smoothstep(max(inner, outer * 0.85), outer, dist)
                : 1.0;
            points += perFrameUbo.lightColor[i].rgb * max(dot(fragNormal, dir), 0.2) * atten;
        }

        bool shadowed = perFrameUbo.shadowParams.x > 0.5 && perFrameUbo.sunDir.w > 0.5;
        // The unshadowed point-light variant takes overbright from the
        // point sum; the no-point and CSM variants use ambient plus sun.
        vec3 excess = max((count > 0 && !shadowed ? points : base) - vec3(1.0), vec3(0.0));
        vec3 gloss = (excess + phong) * perFrameUbo.sunColor.rgb * 0.3;
        fragGloss = shadowed ? gloss : clamp(gloss, 0.0, 1.0);
        fragPointAndNdl = vec4(points, ndl);
        fragDiffuse = clamp(base * mat.tint.rgb, 0.0, 1.0);
    }
}
