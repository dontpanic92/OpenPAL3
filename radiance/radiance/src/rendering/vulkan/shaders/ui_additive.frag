#version 450
layout(set = 0, binding = 0) uniform sampler2D image;
layout(set = 1, binding = 0) uniform sampler2D dissolve_mask;
layout(location = 0) in vec2 texcoord;
layout(location = 1) in vec4 tint;
layout(location = 2) in vec2 mask_texcoord;
layout(location = 0) out vec4 color;
layout(push_constant) uniform Overlay {
    float alpha_cutoff;
    float dissolve_threshold;
    float dissolve_gain;
} overlay;
void main() {
    vec4 texel = texture(image, texcoord);
    if (overlay.dissolve_threshold >= 0.0) {
        texel.a = clamp((texel.a - overlay.dissolve_threshold) * overlay.dissolve_gain, 0.0, 1.0);
        if (overlay.dissolve_gain == 3.0)
            texel.a *= texture(dissolve_mask, mask_texcoord).a;
    } else if (overlay.alpha_cutoff >= 0.0) {
        if (texel.a < overlay.alpha_cutoff)
            discard;
        texel.a = 1.0;
    }
    color = texel * tint;
}
