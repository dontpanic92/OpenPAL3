void main(float3 position, float2 texcoord, float2 out uv : TEXCOORD0,
          float out visibility : TEXCOORD1, float4 out clip : POSITION) {
    float4 world = mul(modelMatrix, float4(position, 1.0));
    float4 view = mul(viewMatrix, world);
    clip = mul(projectionMatrix, view);
    uv = texcoord * uvTransform.xy + uvTransform.zw;
    visibility = customFogParams.x == 1.0 ? vertexFog(world.y, -view.z, false) : 1.0;
}
