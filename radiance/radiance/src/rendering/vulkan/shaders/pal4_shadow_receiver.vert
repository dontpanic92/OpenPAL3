#version 450

layout(push_constant, row_major) uniform Transform {
    mat4 worldToClip;
} transform;
layout(location = 0) in vec3 position;
layout(location = 1) in vec2 uv0;
layout(location = 2) in float strength;
layout(location = 0) out vec2 uv;
layout(location = 1) out float intensity;

void main() {
    vec4 clip = transform.worldToClip * vec4(position, 1.0);
    gl_Position = vec4(clip.x, -clip.y, 0.5 * (clip.z + clip.w), clip.w);
    uv = uv0;
    intensity = strength;
}
