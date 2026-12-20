#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(constant_id = 3) const bool PAL3A_SHADOW = false;
layout(constant_id = 7) const bool SKYBOX = false;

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
} perInstanceUbo;

// Mirror of the per-material UBO from `simple_triangle.frag`. The vertex
// shader consumes `uv_xform` to apply a per-frame UV affine
// (`xy = scale`, `zw = offset`) so PAL4 water materials can animate their
// surface UVs without per-vertex data. Default `MaterialParams` values
// (`uv_scale = (1,1)`, `uv_offset = (0,0)`) make this an identity
// transform — every existing non-animated material is bit-identical.
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(location = 0) in vec3 position;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out float shadowVisibility;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;
    if (SKYBOX && perFrameUbo.timeParams.z != 1.0) {
        gl_Position.z = gl_Position.w;
    }
    fragWorldPos = world.xyz;
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;
    shadowVisibility = 1.0;
    vec4 fog = perFrameUbo.pal3FogParams;
    if (PAL3A_SHADOW && fog.x == 1.0 && mat.misc.w < 0.5) {
        float depth = -(world * perFrameUbo.view).z;
        shadowVisibility = clamp((fog.z - depth) / (fog.z - fog.y) * fog.w, 0.0, 1.0) * fog.w;
    }
}
