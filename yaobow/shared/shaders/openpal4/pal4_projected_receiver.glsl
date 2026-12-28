layout(constant_id = 0) const bool ALPHA_TEST = false;

#ifdef PAL4_PROJECTED_LIGHTMAP
layout(set = 2, binding = 0) uniform sampler2D atlases[2];
layout(location = 0) in vec2 diffuseUv;
layout(location = 3) in vec4 diffuse;
#else
layout(set = 2, binding = 0) uniform sampler2D baseTexture;
layout(location = 0) in vec2 diffuseUv;
layout(location = 1) in vec4 diffuse;
#endif
layout(location = 2) in vec3 worldPosition;
layout(location = 0) out vec4 outColor;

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
    vec4 ambient;
} material;
layout(set = 4, binding = 0) uniform sampler2D projector;
layout(set = 4, binding = 1) uniform ProjectedShadow {
    vec4 worldToU;
    vec4 worldToV;
    vec4 options;
} shadow;

void main() {
#ifdef PAL4_PROJECTED_LIGHTMAP
    // The sector pipeline replaces the ordinary MatFX draw, including its atlas stage.
    outColor = texture(atlases[1], diffuseUv) * diffuse;
#else
    outColor = texture(baseTexture, diffuseUv) * diffuse;
#endif
    if (outColor.a < material.misc.x || (ALPHA_TEST && outColor.a <= 0.0)) {
        discard;
    }
    vec4 p = vec4(worldPosition, 1.0);
    vec2 uv = vec2(dot(shadow.worldToU, p), dot(shadow.worldToV, p));
    vec3 mask = texture(projector, uv).rgb;
    outColor.rgb *= shadow.options.x > 0.0 ? mask : vec3(1.0) - mask;

    if (frame.fogParams.x > 0.5 && material.misc.w < 0.5) {
        float depth = -(p * frame.view).z;
        vec3 fog = frame.fogParams.xyz;
        float visibility = fog.x > 1.5
            ? exp(-pow(max(depth, 0.0) * fog.y, fog.z))
            : clamp((fog.z - depth) / max(fog.z - fog.y, 1e-4), 0.0, 1.0);
        outColor.rgb = mix(frame.fogColor.rgb, outColor.rgb, visibility);
    }
}
