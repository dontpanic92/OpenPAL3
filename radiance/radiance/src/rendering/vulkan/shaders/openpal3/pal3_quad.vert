#version 450

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 localToClip;
    // The shared instance layout places PAL3 lights/crown/tree fields here.
    vec4 reserved[11];
    vec4 eyeDepth;
} instance;

layout(location = 0) in vec3 position;
layout(location = 2) in vec2 uv;
layout(location = 4) in uint argb;

layout(location = 0) out vec2 fragUv;
layout(location = 1) out vec4 diffuse;
layout(location = 2) out float fogDepth;

void main() {
    // Native row-major bytes become a transposed GLSL column-major matrix.
    gl_Position = instance.localToClip * vec4(position, 1.0);
    gl_Position.y = -gl_Position.y;
    fragUv = uv;
    fogDepth = dot(instance.eyeDepth, vec4(position, 1.0));
    diffuse = vec4((argb >> 16) & 255u, (argb >> 8) & 255u,
                   argb & 255u, argb >> 24) / 255.0;
}
