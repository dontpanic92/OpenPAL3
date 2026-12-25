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
layout(location = 2) in vec2 uv;
layout(location = 4) in uint argb;

layout(location = 0) out vec2 fragUv;
layout(location = 1) out vec4 diffuse;
layout(location = 2) out vec3 worldPosition;

const mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                      vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));

void main() {
    vec4 world = vec4(position, 1.0) * instance.model;
    gl_Position = world * frame.view * frame.proj * clip;
    worldPosition = world.xyz;
    fragUv = uv * material.uv_xform.xy + material.uv_xform.zw;
    vec4 prelight = vec4((argb >> 16) & 255u, (argb >> 8) & 255u,
                         argb & 255u, argb >> 24) / 255.0;
    bool skin = material.surface.y > 0.5;
    bool skinPrelit = material.surface.y > 1.5;
    vec4 lit = vec4(material.surface.x * frame.ambient.rgb, skinPrelit ? 0.0 : 1.0);
    if (!skin || skinPrelit) {
        lit.rgb += prelight.rgb;
    }
    if (skinPrelit) {
        lit.a = prelight.a;
    }
    // The effect fragment shader applies live color overrides, not authored tint.
    if (material.surface.z < 0.5) {
        lit *= material.tint;
    }
    diffuse = clamp(lit, 0.0, 1.0);
}
