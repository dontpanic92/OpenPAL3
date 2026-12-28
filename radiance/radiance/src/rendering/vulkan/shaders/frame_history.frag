#version 450

layout(set = 0, binding = 0) uniform sampler2D uFrame;
layout(push_constant) uniform HistoryPush { float alpha; } uHistory;
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;

void main() {
    color = vec4(texture(uFrame, uv).rgb, uHistory.alpha);
}
