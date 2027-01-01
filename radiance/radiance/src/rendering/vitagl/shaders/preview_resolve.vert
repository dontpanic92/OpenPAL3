uniform float2 viewportScale;

void main(
    float3 position,
    float2 out uv : TEXCOORD0,
    float4 out clip : POSITION
) {
    clip = float4(position, 1.0);
    // Both FBOs use the same native orientation; publish row zero as the top for ImGui.
    float2 pixel = (position.xy * 0.5 + 0.5) * viewportScale;
    uv = float2(pixel.x, 1.0 - pixel.y);
}
