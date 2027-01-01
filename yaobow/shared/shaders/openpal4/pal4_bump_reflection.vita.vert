uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;

float3 unitOrZero(float3 v) {
    float lengthSquared = dot(v, v);
    return lengthSquared > 0.0f ? v * rsqrt(lengthSquared) : float3(0, 0, 0);
}

float3 inBasis(float3 v, float3 t, float3 b, float3 n) {
    return float3(dot(v, t), dot(v, b), dot(v, n));
}

void main(
    float3 position,
    float3 normal,
    float2 texcoord,
    float3 tangent,
    float2 out out_uv : TEXCOORD0,
    float3 out out_light : TEXCOORD1,
    float3 out out_reflection_u : TEXCOORD2,
    float3 out out_reflection_v : TEXCOORD3,
    float out out_view_depth : TEXCOORD4,
    float4 out gl_Position : POSITION
) {
    float4 viewPosition = mul(viewMatrix, mul(modelMatrix, float4(position, 1.0f)));
    gl_Position = mul(projectionMatrix, viewPosition);
    out_view_depth = -viewPosition.z;
    out_uv = texcoord;

    float3 x = mul(modelMatrix, float4(1, 0, 0, 0)).xyz;
    float3 y = mul(modelMatrix, float4(0, 1, 0, 0)).xyz;
    float3 z = mul(modelMatrix, float4(0, 0, 1, 0)).xyz;
    float3 axisLengths = float3(dot(x, x), dot(y, y), dot(z, z));
    float3 axisDots = float3(dot(x, y), dot(x, z), dot(y, z));
    bool normalizeAxes = any(abs(axisLengths - 1.0f) > 1e-4f) || any(abs(axisDots) > 1e-4f);
    if (normalizeAxes) {
        x = unitOrZero(x);
        y = unitOrZero(y);
        z = unitOrZero(z);
    }
    float3 n = normalizeAxes ? unitOrZero(normal) : normal;
    float3 b = cross(tangent, n);
    if (normalizeAxes) {
        b = unitOrZero(b);
    }

    // PAL4's private directional frame: -60 degrees about X, then 20 about Y.
    const float3 light = float3(-0.17101007f, -0.8660254f, -0.4698463f);
    float3 localLight = float3(dot(light, x), dot(light, y), dot(light, z));
    out_light = unitOrZero(inBasis(localLight, tangent, b, n));

    float3 vx = mul(viewMatrix, float4(x, 0)).xyz;
    float3 vy = mul(viewMatrix, float4(y, 0)).xyz;
    float3 vz = mul(viewMatrix, float4(z, 0)).xyz;
    out_reflection_u = inBasis(float3(vx.x, vy.x, vz.x), tangent, b, n);
    out_reflection_v = -inBasis(float3(vx.y, vy.y, vz.y), tangent, b, n);
}
