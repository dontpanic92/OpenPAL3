#version 450

layout(set = 2, binding = 0) uniform sampler2D texSampler;
layout(set = 3, binding = 0) uniform MaterialParams {
    vec4 tint;
    vec4 misc;
} mat;
layout(location = 0) in vec2 fragUv;
layout(location = 1) in vec4 diffuse;
layout(location = 0) out vec4 outColor;

void main() {
    vec4 color = texture(texSampler, fragUv) * diffuse;
    // A negative reference disables alpha testing, including at alpha zero.
    if (mat.misc.x >= 0.0 && color.a <= mat.misc.x) {
        discard;
    }
    outColor = color;
}
