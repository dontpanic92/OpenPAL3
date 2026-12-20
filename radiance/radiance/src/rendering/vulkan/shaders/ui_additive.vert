#version 450
layout(location = 0) in vec2 position;
layout(location = 1) in vec2 uv;
layout(location = 2) in vec4 color;
layout(location = 3) in vec2 mask_uv;
layout(location = 0) out vec2 texcoord;
layout(location = 1) out vec4 tint;
layout(location = 2) out vec2 mask_texcoord;
void main() {
    gl_Position = vec4(position, 0.0, 1.0);
    texcoord = uv;
    tint = color;
    mask_texcoord = mask_uv;
}
