void main(
    float3 position,
    float2 out uv : TEXCOORD0,
    float4 out clip : POSITION
) {
    clip = float4(position, 1.0);
    uv = float2(0.5 + 0.5 * position.x, 0.5 - 0.5 * position.y);
}
