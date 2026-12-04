#version 450
#extension GL_ARB_separate_shader_objects : enable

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
} perFrameUbo;

layout(set = 2, binding = 0) uniform sampler2D texSampler[2];
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
    vec4 reflectance;
    vec4 emissive;
} mat;

layout(location = 0) in vec2 fragTexCoord;
layout(location = 1) in vec3 fragWorldPos;
layout(location = 2) in vec3 fragNormal;
layout(location = 3) in vec3 fragTangent;

layout(location = 0) out vec4 outColor;

vec3 tangentSpaceNormal(vec3 normalSample, vec3 geometricNormal, vec3 tangentInput) {
    vec3 tangent = normalize(tangentInput - geometricNormal * dot(tangentInput, geometricNormal));
    vec3 bitangent = normalize(cross(tangent, geometricNormal));
    vec3 mapped = normalSample * 2.0 - 1.0;
    return normalize(tangent * mapped.x + bitangent * mapped.y + geometricNormal * mapped.z);
}

void main() {
    vec4 diffuseSample = texture(texSampler[0], fragTexCoord);
    if (ALPHA_TEST && diffuseSample.a < mat.misc.x) {
        discard;
    }

    vec3 normal = tangentSpaceNormal(
        texture(texSampler[1], fragTexCoord).rgb,
        normalize(fragNormal),
        normalize(fragTangent)
    );
    vec3 lightDir = normalize(perFrameUbo.sunDir.xyz);
    float ndl = max(dot(normal, lightDir), 0.0);
    vec3 lit = perFrameUbo.ambient.rgb * mat.reflectance.x;
    vec3 specular = vec3(0.0);
    if (perFrameUbo.sunDir.w > 0.5) {
        vec3 viewPosition = (vec4(fragWorldPos, 1.0) * perFrameUbo.view).xyz;
        vec3 viewDir = normalize(-viewPosition);
        vec3 viewLightDir = normalize((vec4(lightDir, 0.0) * perFrameUbo.view).xyz);
        vec3 viewNormal = normalize((vec4(normal, 0.0) * perFrameUbo.view).xyz);
        vec3 reflected = reflect(-viewLightDir, viewNormal);
        float spec = pow(max(dot(reflected, viewDir), 0.0), 32.0);
        lit += perFrameUbo.sunColor.rgb * mat.reflectance.y * ndl;
        specular = perFrameUbo.sunColor.rgb * mat.reflectance.z * spec;
    }

    vec3 rgb = diffuseSample.rgb * lit * mat.tint.rgb * mat.tint.a;
    rgb += specular * mat.tint.rgb * mat.tint.a;
    outColor = vec4(rgb, diffuseSample.a * mat.tint.a);

    if (perFrameUbo.fogParams.x > 0.5 && mat.misc.w < 0.5) {
        float depth = -(vec4(fragWorldPos, 1.0) * perFrameUbo.view).z;
        float visibility = clamp(
            (perFrameUbo.fogParams.z - depth) /
                max(perFrameUbo.fogParams.z - perFrameUbo.fogParams.y, 1.0e-4),
            0.0,
            1.0
        );
        outColor.rgb = mix(
            perFrameUbo.fogColor.rgb * outColor.a,
            outColor.rgb,
            visibility
        );
    }
}
