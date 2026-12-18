#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;
    vec4 lightPos[16];
    vec4 lightColor[16];
    vec4 sunDir;
    vec4 sunColor;
} frame;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} instance;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 uv0;
layout(location = 3) in vec2 uv1;

layout(location = 0) out vec2 maskUv;
layout(location = 1) out vec2 colorUv;
layout(location = 2) out vec3 lighting;
layout(location = 3) out vec3 worldPosition;

void main() {
    mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                     vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));
    vec4 world = vec4(position, 1) * instance.model;
    worldPosition = world.xyz;
    gl_Position = world * frame.view * frame.proj * clip;
    vec3 n = normalize(normal * mat3(instance.model));
    lighting = frame.ambient.rgb;
    if (frame.sunDir.w > 0.5) {
        lighting += max(dot(n, normalize(frame.sunDir.xyz)), 0.0) * frame.sunColor.rgb;
    }
    lighting = clamp(lighting * mat.tint.rgb, 0.0, 1.0);
    maskUv = uv0 * mat.uv_xform.xy + mat.uv_xform.zw;
    colorUv = uv1;
}
