uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;
uniform float4 uvTransform;

void main(
    float3 position,
    float2 texcoord,
    float2 texcoord2,
    float4 diffuse,
    float2 out out_texcoord : TEXCOORD0,
    float2 out out_lightmap_uv : TEXCOORD1,
    float4 out out_diffuse : TEXCOORD2,
    float out out_view_depth : TEXCOORD3,
    float4 out gl_Position : POSITION
) {
    float4 viewPosition = mul(viewMatrix, mul(modelMatrix, float4(position, 1.0f)));
    gl_Position = mul(projectionMatrix, viewPosition);
    out_texcoord = texcoord * uvTransform.xy + uvTransform.zw;
    out_lightmap_uv = texcoord2;
    out_diffuse = diffuse.bgra;
    out_view_depth = -viewPosition.z;
}
