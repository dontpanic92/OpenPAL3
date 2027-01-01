uniform float4x4 projectionMatrix;

void main(
    float3 position,
    float2 texcoord,
    float diffuse,
    float3 out maskInput : TEXCOORD0,
    float4 out clip : POSITION
) {
    clip = mul(projectionMatrix, float4(position, 1.0));
    maskInput = float3(texcoord.x, 1.0 - texcoord.y, diffuse);
}
