#version 450

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;
} frame;
layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} instance;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 surface;
} material;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 uv;
layout(location = 4) in uint argb;

layout(location = 0) out vec2 baseUv;
layout(location = 1) out vec2 envUv;
layout(location = 2) out vec4 diffuse;
layout(location = 3) out float viewDepth;

const mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                      vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));

void main() {
    mat4 modelView = instance.model * frame.view;
    vec4 viewPosition = vec4(position, 1.0) * modelView;
    gl_Position = viewPosition * frame.proj * clip;
    viewDepth = -viewPosition.z;
    baseUv = uv * material.uv_xform.xy + material.uv_xform.zw;

    mat3 linear = mat3(modelView);
    vec3 n = abs(determinant(linear)) > 1e-8
        ? normal * transpose(inverse(linear)) : vec3(0);
    float lengthSquared = dot(n, n);
    n = lengthSquared > 0.0 ? n * inversesqrt(lengthSquared) : vec3(0);
    envUv = vec2(0.5) + n.xy * vec2(0.5, -0.5);

    vec4 prelight = vec4((argb >> 16) & 255u, (argb >> 8) & 255u,
                         argb & 255u, argb >> 24) / 255.0;
    vec3 light = frame.ambient.rgb * material.surface.x;
    diffuse = clamp(vec4(light + prelight.rgb * material.surface.w, 1.0) * material.tint,
                    0.0, 1.0);
}
