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
    vec4 timeParams; // y = scene emissive factor
    vec4 pal3FogParams;
} scene;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
    vec4 lightPos[2];
    vec4 lightDiffuse[2];
    vec4 lightAmbient[2];
    vec4 lightAttenuation[2];
} instance;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 diffuse;
    vec4 misc;
    vec4 uv_xform;
    vec4 ambient;
    vec4 emissive;
    vec4 light_positions[2];
    vec4 light_colors[2];
    vec4 light_ambient[2];
    vec4 light_attenuation[2];
    vec4 actor_diffuse;
    vec4 geom_flags;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 diffuseIn;
layout(location = 3) in vec2 lightmapIn;
layout(location = 0) out vec2 diffuseUv;
layout(location = 1) out vec2 lightmapUv;
layout(location = 2) out vec3 worldPos;
layout(location = 3) out vec3 pointColor;
layout(location = 4) flat out vec2 pointCoverage; // x = present, y = COLOR.a
layout(location = 5) out float fogVisibility;

const mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                       vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));

void main() {
    vec4 world = vec4(position, 1.0) * instance.model;
    gl_Position = world * scene.view * scene.proj * clip;
    vec4 fog = scene.pal3FogParams;
    fogVisibility = 1.0;
    if (fog.x == 2.0) {
        fogVisibility = clamp(1.0 - (world.y + fog.y) / fog.z, 0.0, 1.0);
    } else if (fog.x == 1.0) {
        float depth = -(world * scene.view).z;
        fogVisibility = clamp((fog.z - depth) / (fog.z - fog.y) * fog.w, 0.0, 1.0) * fog.w;
    }
    worldPos = world.xyz;
    diffuseUv = diffuseIn * mat.uv_xform.xy + mat.uv_xform.zw;
    lightmapUv = lightmapIn;

    pointColor = vec3(0.0);
    float nodeOpacity = mat.geom_flags.y;
    float alpha = clamp(mat.diffuse.a * (nodeOpacity < 0.0 ? 1.0 : nodeOpacity), 0.0, 1.0);
    pointCoverage = vec2(0.0, nodeOpacity < 0.0 ? 1.0 : alpha);
    if (instance.lightPos[0].w > 0.0) {
        vec3 localLight = (vec4(instance.lightPos[0].xyz, 1.0) * inverse(instance.model)).xyz;
        vec3 delta = localLight - position;
        float distance = length(delta);
        float lambert = distance > 0.0 ? max(dot(normal, delta / distance), 0.0) : 0.0;
        vec3 a = instance.lightAttenuation[0].xyz;
        float attenuation = 1.0 / (a.x + distance * (a.y + distance * a.z));
        pointColor = clamp(
            (scene.ambient.rgb + instance.lightAmbient[0].rgb) * mat.ambient.rgb
            + scene.timeParams.y * mat.emissive.rgb
            + attenuation * lambert * instance.lightDiffuse[0].rgb * mat.diffuse.rgb,
            0.0, 1.0);
        pointCoverage = vec2(1.0, alpha);
    }
}
