#version 450
#extension GL_ARB_separate_shader_objects : enable

layout(set = 2, binding = 0) uniform sampler2D textures[2];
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
} frame;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(location = 0) in vec2 maskUv;
layout(location = 1) in vec2 colorUv;
layout(location = 2) in vec3 lighting;
layout(location = 3) in vec3 worldPosition;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 color = texture(textures[1], colorUv);
    color.a *= mat.tint.a * texture(textures[0], maskUv).a;
    vec3 rgb = color.rgb * lighting;
    if (frame.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float depth = -(vec4(worldPosition, 1.0) * frame.view).z;
        vec3 fog = frame.fogParams.xyz;
        float visibility = fog.x > 1.5
            ? exp(-pow(max(depth, 0.0) * fog.y, fog.z))
            : clamp((fog.z - depth) / max(fog.z - fog.y, 1e-4), 0.0, 1.0);
        rgb = mix(frame.fogColor.rgb, rgb, visibility);
    }
    // Textures are straight-alpha; the engine's additive pipeline expects premultiplied RGB.
    outColor = vec4(rgb * color.a, color.a);
}
