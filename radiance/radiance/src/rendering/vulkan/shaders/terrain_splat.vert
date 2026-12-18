#version 450
#extension GL_ARB_separate_shader_objects : enable

// PAL5 terrain computes lighting at mesh vertices before splatting textures.
layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
    vec4 ambient;            // rgb = ambient color, w = light count
    vec4 lightPos[16];       // xyz = world position, w = outer radius
    vec4 lightColor[16];     // rgb = color, w = inner radius
    vec4 sunDir;
    vec4 sunColor;
} perFrameUbo;

layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} perInstanceUbo;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 inTexCoord;   // per-block weight-atlas UV [0,1]
layout(location = 4) in uint inColor;      // packed D3DCOLOR 0xAARRGGBB

layout(location = 0) out vec2 fragAtlasUV;
layout(location = 1) out vec3 fragWorldPos;
layout(location = 2) out vec4 fragPrelightNdl;
layout(location = 3) out vec4 fragDiffuseSpec;
layout(location = 4) out vec3 fragPointLight;

mat4 clip = mat4(vec4(1.0, 0.0, 0.0, 0.0),
                 vec4(0.0, -1.0, 0.0, 0.0),
                 vec4(0.0, 0.0, 0.5, 0.5),
                 vec4(0.0, 0.0, 0, 1.0));

void main() {
    vec4 world = vec4(position, 1.0) * perInstanceUbo.model;
    gl_Position = world * perFrameUbo.view * perFrameUbo.proj * clip;

    fragAtlasUV = inTexCoord;
    fragWorldPos = world.xyz;
    vec3 n = normalize(normal * mat3(perInstanceUbo.model));
    vec3 prelight = vec3(
        float((inColor >> 16) & 0xFFu),
        float((inColor >> 8) & 0xFFu),
        float(inColor & 0xFFu)
    ) / 255.0;

    float ndl = 0.0;
    float specular = 0.0;
    vec3 diffuse = perFrameUbo.ambient.rgb;
    if (perFrameUbo.sunDir.w > 0.5) {
        vec3 sun = normalize(perFrameUbo.sunDir.xyz);
        ndl = dot(n, sun);
        diffuse += perFrameUbo.sunColor.rgb * 0.6 * max(ndl, 0.0);
        if (ndl > 0.0) {
            vec3 eye = -(world * perFrameUbo.view).xyz;
            float eyeLength = length(eye);
            if (eyeLength > 0.0) {
                vec3 reflected = reflect(-sun, n) * mat3(perFrameUbo.view);
                specular = pow(max(dot(reflected, eye / eyeLength), 0.0), 32.0);
            }
        }
    }

    // The unshadowed path clamps the baked-color product at each vertex.
    // The shadow path interpolates prelight and signed N·L separately.
    fragDiffuseSpec = vec4(clamp(diffuse * prelight, vec3(0.0), vec3(1.0)), specular);
    fragPrelightNdl = vec4(prelight, ndl);

    fragPointLight = vec3(0.0);
    for (int i = 0; i < int(perFrameUbo.ambient.w); i++) {
        vec3 d = perFrameUbo.lightPos[i].xyz - world.xyz;
        float dist = length(d);
        vec3 light = dist > 0.0 ? d / dist : vec3(0.0, 1.0, 0.0);
        float outer = perFrameUbo.lightPos[i].w;
        float inner = perFrameUbo.lightColor[i].w;
        float attenuation = 1.0;
        if (outer < 1.0e18) {
            attenuation = 1.0 - smoothstep(max(inner, outer * 0.85), outer, dist);
        }
        fragPointLight += perFrameUbo.lightColor[i].rgb * max(dot(n, light), 0.2) * attenuation;
    }
}
