#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL3 static geometry shader (unbaked POL) — vertex stage. Reproduces
// the original PAL3 `gfxscript/geom_1L.gbf` / `geom_2L.gbf` (`vs_1_1`) model:
// lighting is computed **per vertex** (Gouraud) and modulated by the texture in
// the fragment stage, exactly like the skin shaders but without bone skinning:
//
//   perLight_i = atten_i * max(N·L_i, 0) * diffuse_i.rgb + ambient_i.rgb
//   color.rgb  = saturate( SUM_{i in 1..2} perLight_i )   // vs_1_1 clamps COLOR
//   finalPixel = texture * color                          // ColorOp = Modulate
//
// World/normal transform follows radiance's row-vector convention (`v * M`).
// Lightmapped POL surfaces use `LightMapMaterialDef` instead of this path.
layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
    vec4 lightPos[2];        // w = present
    vec4 lightDiffuse[2];
    vec4 lightAmbient[2];
    vec4 lightAttenuation[2];
} perInstanceUbo;

layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
    vec4 uv_xform;
} mat;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;

layout(location = 0) out vec2 fragTexCoord;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec3 fragColor;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;

    vec3 worldPos = world.xyz;
    vec3 N = normalize(normal * mat3(perInstanceUbo.model));

    vec3 lit = perInstanceUbo.lightPos[0].w == 0.0 ? perFrameUbo.ambient.rgb : vec3(0.0);
    for (int i = 0; i < 2; i++) {
        if (perInstanceUbo.lightPos[i].w == 0.0) continue;
        vec3 d = perInstanceUbo.lightPos[i].xyz - worldPos;
        float dist = length(d);
        vec3 L = dist > 0.0 ? d / dist : vec3(0.0, 1.0, 0.0);
        float atten = 1.0 / dot(perInstanceUbo.lightAttenuation[i].xyz,
                                vec3(1.0, dist, dist * dist));
        lit += perInstanceUbo.lightDiffuse[i].rgb * max(dot(N, L), 0.0) * atten
            + perInstanceUbo.lightAmbient[i].rgb;
    }

    // vs_1_1 clamps the interpolated COLOR output to [0,1].
    fragColor = clamp(lit, 0.0, 1.0);

    fragWorldPos = worldPos;
    fragTexCoord = inTexCoord * mat.uv_xform.xy + mat.uv_xform.zw;
}
