#version 450

layout(constant_id = 0) const bool ALPHA_TEST = true;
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
layout(set = 2, binding = 0) uniform sampler2D textures[3];
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 reflectance;
} material;

layout(location = 0) in vec2 uv;
layout(location = 1) in vec3 tangentLight;
layout(location = 2) in vec3 reflectionU;
layout(location = 3) in vec3 reflectionV;
layout(location = 4) in float viewDepth;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 base = texture(textures[0], uv);
    float alpha = base.a * material.tint.a;
    if (ALPHA_TEST && alpha < material.misc.x) {
        discard;
    }
    vec3 n = texture(textures[1], uv).rgb * 2.0 - 1.0;
    float lambert = clamp(dot(n, tangentLight), 0.0, 1.0);
    vec3 lit = clamp(material.tint.rgb * (material.reflectance.x + material.reflectance.y * lambert), 0.0, 1.0);
    vec2 reflectedUv = vec2(dot(n, reflectionU), dot(n, reflectionV)) * 0.5 + 0.5;
    vec3 reflection = texture(textures[2], reflectedUv).rgb * material.reflectance.z;
    vec3 rgb = material.reflectance.w > 0.5
        ? base.rgb * (lit + reflection)
        : base.rgb * lit + reflection;
    rgb = clamp(rgb, 0.0, 1.0);
    if (frame.fogParams.x > 0.5 && material.misc.w < 0.5) {
        vec3 fog = frame.fogParams.xyz;
        float visibility = fog.x > 1.5
            ? exp(-pow(max(viewDepth, 0.0) * fog.y, fog.z))
            : clamp((fog.z - viewDepth) / max(fog.z - fog.y, 1e-4), 0.0, 1.0);
        rgb = mix(frame.fogColor.rgb, rgb, visibility);
    }
    outColor = vec4(rgb, alpha);
}
