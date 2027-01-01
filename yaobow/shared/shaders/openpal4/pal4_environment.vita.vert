uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;
uniform float4 uvTransform;
uniform float4 sceneAmbient;
uniform float4 materialSurface;
uniform float4 vertexTint;

void main(
    float3 position,
    float3 normal,
    float2 texcoord,
    float4 diffuse,
    float2 out out_base_uv : TEXCOORD0,
    float2 out out_env_uv : TEXCOORD1,
    float4 out out_diffuse : TEXCOORD2,
    float out out_view_depth : TEXCOORD3,
    float4 out gl_Position : POSITION
) {
    float4x4 modelView = mul(viewMatrix, modelMatrix);
    float4 viewPosition = mul(modelView, float4(position, 1.0f));
    gl_Position = mul(projectionMatrix, viewPosition);
    out_view_depth = -viewPosition.z;
    out_base_uv = texcoord * uvTransform.xy + uvTransform.zw;

    float3 x = mul(modelView, float4(1, 0, 0, 0)).xyz;
    float3 y = mul(modelView, float4(0, 1, 0, 0)).xyz;
    float3 z = mul(modelView, float4(0, 0, 1, 0)).xyz;
    // Cofactor columns give the inverse-transpose direction without a matrix inverse.
    float3 cx = cross(y, z);
    float det = dot(x, cx);
    float3 n = float3(0, 0, 0);
    if (abs(det) > 1e-8f) {
        float3 mapped = cx * normal.x + cross(z, x) * normal.y + cross(x, y) * normal.z;
        float lengthSquared = dot(mapped, mapped);
        if (lengthSquared > 0.0f) {
            n = mapped * rsqrt(lengthSquared) * sign(det);
        }
    }
    out_env_uv = float2(0.5f, 0.5f) + n.xy * float2(0.5f, -0.5f);
    float3 light = sceneAmbient.rgb * materialSurface.x + diffuse.bgr * materialSurface.w;
    out_diffuse = saturate(float4(light, 1.0f) * vertexTint);
}
