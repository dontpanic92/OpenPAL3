#version 450

layout(set = 0, binding = 0) uniform PerFrameUbo {
    mat4 view;
    mat4 proj;
} frame;
layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
} instance;

layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 uv0;
layout(location = 3) in vec3 tangent;
layout(location = 0) out vec2 uv;
layout(location = 1) out vec3 tangentLight;
layout(location = 2) out vec3 reflectionU;
layout(location = 3) out vec3 reflectionV;
layout(location = 4) out float viewDepth;

const mat4 clip = mat4(vec4(1, 0, 0, 0), vec4(0, -1, 0, 0),
                      vec4(0, 0, 0.5, 0.5), vec4(0, 0, 0, 1));

vec3 unitOrZero(vec3 v) {
    float lengthSquared = dot(v, v);
    return lengthSquared > 0.0 ? v * inversesqrt(lengthSquared) : vec3(0);
}

void main() {
    vec4 viewPosition = vec4(position, 1) * instance.model * frame.view;
    gl_Position = viewPosition * frame.proj * clip;
    viewDepth = -viewPosition.z;
    uv = uv0;

    mat3 model = mat3(instance.model);
    vec3 x = vec3(1, 0, 0) * model;
    vec3 y = vec3(0, 1, 0) * model;
    vec3 z = vec3(0, 0, 1) * model;
    bool normalizeAxes = any(greaterThan(abs(vec3(dot(x, x), dot(y, y), dot(z, z)) - 1.0), vec3(1e-4)))
        || any(greaterThan(abs(vec3(dot(x, y), dot(x, z), dot(y, z))), vec3(1e-4)));
    mat3 rotation = normalizeAxes
        ? mat3(unitOrZero(x), unitOrZero(y), unitOrZero(z))
        : transpose(model);
    vec3 n = normalizeAxes ? unitOrZero(normal) : normal;
    vec3 b = cross(tangent, n);
    if (normalizeAxes) {
        b = unitOrZero(b);
    }
    mat3 basis = mat3(tangent, b, n);

    // Private directional frame: -60 degrees about X, then 20 about Y.
    const float pitch = radians(-60.0);
    const float yaw = radians(20.0);
    vec3 light = -vec3(sin(yaw) * cos(pitch), -sin(pitch), cos(yaw) * cos(pitch));
    tangentLight = unitOrZero(light * rotation * basis);

    // The port view already has the retail D3D camera's lateral axes.
    mat3 viewAxes = transpose(rotation) * mat3(frame.view);
    reflectionU = viewAxes[0] * basis;
    reflectionV = -viewAxes[1] * basis;
}
