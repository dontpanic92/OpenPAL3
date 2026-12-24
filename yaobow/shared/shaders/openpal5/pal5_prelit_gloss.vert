#version 450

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
    vec4 timeParams;
    vec4 pal3FogParams;
    vec4 pal3FogColor;
    vec4 grassColor;
    vec4 waterTime;
    vec4 pal5StaticGlossLift;
    vec4 pal5SkinLighting;
    vec4 pal5PrelitAmbient;
    vec4 pal5PrelitSun;
    vec4 pal5GlossAndUnshadowed;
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
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 uv;
layout(location = 4) in uint argb;
layout(location = 0) out vec2 fragUv;
layout(location = 1) out vec3 worldPosition;
layout(location = 2) out vec4 diffuse;
layout(location = 3) out vec4 gloss;

void main() {
    mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                     vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));
    vec4 world = vec4(position, 1) * instance.model;
    vec4 viewPosition = world * frame.view;
    gl_Position = viewPosition * frame.proj * clip;
    worldPosition = world.xyz;
    fragUv = uv * material.uv_xform.xy + material.uv_xform.zw;
    vec3 n = normalize(normal * mat3(instance.model));
    vec3 lit = frame.ambient.rgb;
    gloss = vec4(0);
    if (frame.sunDir.w > 0.5) {
        vec3 lightDir = normalize(frame.sunDir.xyz);
        float ndl = dot(n, lightDir);
        lit += max(ndl, 0.0) * frame.sunColor.rgb;
        vec3 viewNormal = (vec4(n, 0) * frame.view).xyz;
        vec3 viewLight = (vec4(lightDir, 0) * frame.view).xyz;
        float highlight = ndl > 0.0
            ? pow(max(dot(reflect(-viewLight, viewNormal),
                          normalize(-viewPosition.xyz)), 0.0), 32.0)
            : 0.0;
        if (frame.shadowParams.x > 0.5) {
            vec3 rawAmbient = frame.pal5PrelitAmbient.w > 0.5
                ? frame.pal5PrelitAmbient.rgb : frame.ambient.rgb;
            lit = rawAmbient + max(ndl, 0.0) * frame.sunColor.rgb;
            gloss = vec4((max(lit - 1.0, 0.0) + highlight)
                * frame.sunColor.rgb * frame.pal5GlossAndUnshadowed.x, max(ndl, 0.0));
        } else {
            gloss.rgb = clamp((max(lit - 1.0, 0.0) + highlight)
                * frame.sunColor.rgb * frame.pal5GlossAndUnshadowed.x, 0.0, 1.0);
        }
    }
    diffuse = unpackUnorm4x8(argb).zyxw * material.tint;
}
