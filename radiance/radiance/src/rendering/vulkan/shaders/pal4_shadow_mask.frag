#version 450

layout(set = 0, binding = 0) uniform sampler2D maskTexture;
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;

void main() {
    float alpha = texture(maskTexture, uv).a;
    if (alpha <= 0.0) {
        discard;
    }
    color = vec4(0.0, 0.0, 0.0, alpha);
}
