uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;
uniform float4 uvTransform;
uniform float4 uvCross;

void main(
    float3 position,
    float2 texcoord,
    float4 diffuse,
    float2 out out_texcoord : TEXCOORD0,
    float4 out out_diffuse : TEXCOORD1,
    float out out_view_depth : TEXCOORD2,
    float4 out gl_Position : POSITION
) {
    float4 viewPosition = mul(viewMatrix, mul(modelMatrix, float4(position, 1.0f)));
    gl_Position = mul(projectionMatrix, viewPosition);
    out_view_depth = -viewPosition.z;
    out_texcoord = texcoord * uvTransform.xy + uvTransform.zw + texcoord.yx * uvCross.xy;
    // The packed ARGB u32 arrives as normalized B, G, R, A bytes.
    out_diffuse = diffuse.bgra;
}
