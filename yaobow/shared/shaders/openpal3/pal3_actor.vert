#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(constant_id = 10) const bool USE_MV3_NORMAL = false;

// gbengine's shared geom/skin constant setup (PAL3 0x100158e7):
// each ranked light gets its own ambient constant, including scene and emission.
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
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 ambient;
    vec4 emissive;
    vec4 light_positions[2];
    vec4 light_colors[2];
    vec4 light_ambient[2];
    vec4 light_attenuation[2];
    vec4 diffuse;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec3 fragColor;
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
    if (fog.x == 2.0) {
        fogVisibility = clamp(1.0 - (world.y + fog.y) / fog.z, 0.0, 1.0);
    } else if (fog.x == 1.0) {
        float depth = -(world * perFrameUbo.view).z;
        fogVisibility = clamp((fog.z - depth) / (fog.z - fog.y) * fog.w, 0.0, 1.0) * fog.w;
    }

    vec3 base = perFrameUbo.ambient.rgb * mat.ambient.rgb
              + perFrameUbo.timeParams.y * mat.emissive.rgb;
    vec3 lit = base;
    if (perInstanceUbo.lightPos[0].w != 0.0) {
        mat4 invModel = inverse(perInstanceUbo.model);
        // Native geom passes consume the MV3 blend directly; skin passes normalize.
        vec3 N = USE_MV3_NORMAL ? normal : normalize(normal);
        lit = vec3(0.0);
        for (int i = 0; i < 2; i++) {
            if (perInstanceUbo.lightPos[i].w == 0.0) continue;
            vec3 localLight = (vec4(perInstanceUbo.lightPos[i].xyz, 1.0) * invModel).xyz;
            vec3 d = localLight - position;
            float dist = length(d);
            float lambert = dist > 0.0 ? max(dot(N, d / dist), 0.0) : 0.0;
            vec3 a = perInstanceUbo.lightAttenuation[i].xyz;
            float atten = 1.0 / (a.x + dist * (a.y + dist * a.z));
            lit += base + perInstanceUbo.lightAmbient[i].rgb * mat.ambient.rgb
                 + perInstanceUbo.lightDiffuse[i].rgb * mat.diffuse.rgb * lambert * atten;
        }
    }

    // vs_1_1 clamps the interpolated COLOR output to [0,1] before it reaches the
    // texture stage; replicate that here so bright keys don't blow out the
    // texture modulation.
    fragColor = clamp(lit, 0.0, 1.0);

    fragWorldPos = world.xyz;
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;
}
