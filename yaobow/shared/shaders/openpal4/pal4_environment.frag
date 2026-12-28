#version 450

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
    vec4 surface;
} material;

layout(location = 0) in vec2 baseUv;
layout(location = 1) in vec2 envUv;
layout(location = 2) in vec4 diffuse;
layout(location = 3) in float viewDepth;
layout(location = 0) out vec4 outColor;

void main() {
    bool overlay = material.surface.y == 2.0;
    if (overlay) {
        outColor = texture(textures[1], envUv);
        outColor.rgb *= material.surface.z;
    } else {
        outColor = texture(textures[0], baseUv) * diffuse;
        if (material.surface.y == 1.0) {
            if (material.tint.a == 1.0) {
                vec3 env = texture(textures[1], envUv).rgb * material.surface.z;
                outColor.rgb = min(outColor.rgb + env, vec3(1.0));
            } else if (outColor.a <= 0.0) {
                discard;
            }
        }
    }
    if (outColor.a < material.misc.x) {
        discard;
    }
    if (frame.fogParams.x > 0.5 && material.misc.w < 0.5) {
        vec3 fog = frame.fogParams.xyz;
        float visibility = fog.x > 1.5
            ? exp(-pow(max(viewDepth, 0.0) * fog.y, fog.z))
            : clamp((fog.z - viewDepth) / max(fog.z - fog.y, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(overlay ? vec3(0.0) : frame.fogColor.rgb, outColor.rgb, visibility);
    }
}
