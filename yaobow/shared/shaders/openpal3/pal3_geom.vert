#version 450
#extension GL_ARB_separate_shader_objects : enable

// Single-texture POL: geom_c1 uses authored D3DCOLOR. The other variants
// evaluate the same material constants as the actor shader in mesh space.
//
// NOTE: this shader intentionally sticks to a conservative GLSL subset
// (no `unpackUnorm4x8`, no early `return` from `main`, structured if/else
// only). The OHOS GPU driver shader compiler (libbishenggpucompiler) crashes
// while compiling the previous form of this shader.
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
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
    vec4 lightPos[2];        // w = present
    vec4 lightDiffuse[2];
    vec4 lightAmbient[2];
    vec4 lightAttenuation[2];
} perInstanceUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 diffuse;
    vec4 misc;
    vec4 uv_xform;
    vec4 ambient;
    vec4 emissive;
    vec4 light_positions[2];
    vec4 light_colors[2];
    vec4 light_ambient[2];
    vec4 light_attenuation[2];
    vec4 actor_diffuse;
    vec4 geom_flags;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;
layout(location = 4) in uint argb;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec4 fragColor;
layout(location = 3) out float fogVisibility;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;
    vec4 fog = perFrameUbo.pal3FogParams;
    fogVisibility = 1.0;
    if (fog.x == 2.0 && (mat.geom_flags.x == 0.0 || fog.w != 0.0)) {
        fogVisibility = clamp(1.0 - (world.y + fog.y) / fog.z, 0.0, 1.0);
    } else if (fog.x == 1.0) {
        float depth = -(world * perFrameUbo.view).z;
        fogVisibility = clamp((fog.z - depth) / (fog.z - fog.y) * fog.w, 0.0, 1.0) * fog.w;
    }

    fragWorldPos = world.xyz;
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;

    if (mat.geom_flags.x != 0.0) {
        // Authored D3DCOLOR (0xAARRGGBB), expanded to RGBA. Equivalent to
        // `unpackUnorm4x8(argb).bgra` without the GLSL.std.450 ext-inst.
        fragColor = vec4(
            float((argb >> 16u) & 255u),
            float((argb >> 8u) & 255u),
            float(argb & 255u),
            float((argb >> 24u) & 255u)) / 255.0;
    } else {
        vec3 base = perFrameUbo.ambient.rgb * mat.ambient.rgb
                  + perFrameUbo.timeParams.y * mat.emissive.rgb;
        vec3 lit = base;
        if (perInstanceUbo.lightPos[0].w != 0.0) {
            mat4 invModel = inverse(perInstanceUbo.model);
            lit = vec3(0.0);
            for (int i = 0; i < 2; i++) {
                if (perInstanceUbo.lightPos[i].w != 0.0) {
                    vec3 localLight = (vec4(perInstanceUbo.lightPos[i].xyz, 1.0) * invModel).xyz;
                    vec3 d = localLight - position;
                    float dist = length(d);
                    float lambert = dist > 0.0 ? max(dot(normal, d / dist), 0.0) : 0.0;
                    vec3 a = perInstanceUbo.lightAttenuation[i].xyz;
                    float atten = 1.0 / (a.x + dist * (a.y + dist * a.z));
                    lit += base + perInstanceUbo.lightAmbient[i].rgb * mat.ambient.rgb
                         + perInstanceUbo.lightDiffuse[i].rgb * mat.diffuse.rgb * lambert * atten;
                }
            }
        }
        float nodeOpacity = mat.geom_flags.y < 0.0 ? 1.0 : mat.geom_flags.y;
        fragColor = clamp(vec4(lit, mat.diffuse.a * nodeOpacity), 0.0, 1.0);
    }
}
