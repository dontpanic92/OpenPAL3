uniform float4x4 projectionMatrix;

void main(
    float3 position,
    float2 texcoord,
    float2 out uv : TEXCOORD0,
    float4 out clip : POSITION
) {
    clip = mul(projectionMatrix, float4(position, 1.0));
    uv = texcoord;
}
