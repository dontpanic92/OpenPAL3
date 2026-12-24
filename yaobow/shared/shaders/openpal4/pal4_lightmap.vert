#version 450

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
} frame;
layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} instance;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} material;

layout(location = 0) in vec3 position;
layout(location = 2) in vec2 uv0;
layout(location = 3) in vec2 uv1;
layout(location = 4) in uint argb;

layout(location = 0) out vec2 diffuseUv;
layout(location = 1) out vec2 lightmapUv;
layout(location = 2) out vec3 worldPosition;
layout(location = 3) out vec4 vertexColor;

const mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                      vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));

void main() {
    vec4 world = vec4(position, 1.0) * instance.model;
    gl_Position = world * frame.view * frame.proj * clip;
    worldPosition = world.xyz;
    diffuseUv = uv0 * material.uv_xform.xy + material.uv_xform.zw;
    lightmapUv = uv1;
    vertexColor = vec4((argb >> 16) & 255u, (argb >> 8) & 255u,
                       argb & 255u, argb >> 24) / 255.0;
}
