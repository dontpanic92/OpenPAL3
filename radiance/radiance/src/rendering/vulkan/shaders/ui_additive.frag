#version 450
layout(set = 0, binding = 0) uniform sampler2D image;
layout(location = 0) in vec2 texcoord;
layout(location = 1) in vec4 tint;
layout(location = 0) out vec4 color;
layout(push_constant) uniform Overlay {
    float alpha_cutoff;
} overlay;
void main() {
    vec4 texel = texture(image, texcoord);
    if (overlay.alpha_cutoff >= 0.0) {
        if (texel.a < overlay.alpha_cutoff)
            discard;
        texel.a = 1.0;
    }
    color = texel * tint;
}
