#version 450

layout(set = 0, binding = 0) uniform sampler2D mask;
layout(push_constant) uniform Push {
    vec2 levels;
} pc;

layout(location = 0) out vec4 outColor;

void main() {
    ivec2 pixel = ivec2(gl_FragCoord.xy);
    vec4 filtered = texelFetch(mask, pixel, 0);
    // The native untextured quad starts at integer pixel centers.
    float y = float(pixel.y) / float(textureSize(mask, 0).y);
    float level = mix(pc.levels.x, pc.levels.y, y);
    outColor = filtered + (vec4(1.0) - filtered) * level;
}
