uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;

void main(
    float3 position,
    float2 texcoord,
    float4 diffuse,
    float2 out out_texcoord : TEXCOORD0,
    float4 out out_diffuse : TEXCOORD1,
    float4 out gl_Position : POSITION
) {
    gl_Position = mul(projectionMatrix, mul(viewMatrix, mul(modelMatrix, float4(position, 1.0f))));
    out_texcoord = texcoord;
    // The packed ARGB u32 arrives as normalized B, G, R, A bytes.
    out_diffuse = diffuse.bgra;
}
