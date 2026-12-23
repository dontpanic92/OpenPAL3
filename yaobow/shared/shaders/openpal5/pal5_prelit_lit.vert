#version 450
#extension GL_GOOGLE_include_directive : require
#include "pal5_point_light.glsl"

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

    vec3 n = normalize(normal * transpose(inverse(mat3(instance.model))));
    bool hasPrelitColors = frame.pal5PrelitAmbient.w > 0.5;
    vec3 sunColor = hasPrelitColors ? frame.pal5PrelitSun.rgb : frame.sunColor.rgb;
    vec3 lights = vec3(0.0);
    if (frame.sunDir.w > 0.5) {
        lights += sunColor * max(dot(n, normalize(frame.sunDir.xyz)), 0.0);
    }
    for (int i = 0; i < int(frame.ambient.w); ++i) {
        lights += pal5PointLight(n, world.xyz, frame.lightPos[i], frame.lightColor[i].rgb);
    }
    vec3 baked = vec3((argb >> 16) & 255u, (argb >> 8) & 255u, argb & 255u) / 255.0;
    vec3 ambient = material.surface.x *
        (hasPrelitColors ? frame.pal5PrelitAmbient.rgb : frame.ambient.rgb);
    vec3 direct = material.surface.y * lights;
    bool modulated = material.surface.z > 0.5 && any(notEqual(material.tint, vec4(1.0)));
    // Both branches take alpha from material diffuse. Only the modulated branch
    // puts material RGB in global ambient and uses vertex color as ambient input.
    vec3 rgb = modulated ? (baked + ambient + direct) * material.tint.rgb
                         : baked + ambient + direct;
    diffuse = vec4(clamp(rgb, 0.0, 1.0), modulated ? material.tint.a : 1.0);
}
