uniform float4 vertexTint;
uniform float4 drawParams;

void main(float3 position, float3 normal, float2 texcoord, float2 texcoord2,
          float4 out uv : TEXCOORD0, float3 out point : TEXCOORD1,
          float2 out coverage : TEXCOORD2, float2 out fog : TEXCOORD3, float4 out clip : POSITION) {
    float4 world = mul(modelMatrix, float4(position, 1.0));
    float4 view = mul(viewMatrix, world);
    clip = mul(projectionMatrix, view);
    uv = float4(texcoord * uvTransform.xy + uvTransform.zw, texcoord2);
    fog = float2(-view.z, vertexFog(world.y, -view.z, true));
    float opacity = drawParams.y < 0.0 ? 1.0 : drawParams.y;
    float alpha = saturate(vertexTint.a * opacity);
    point = float3(0.0, 0.0, 0.0);
    coverage = float2(0.0, drawParams.y < 0.0 ? 1.0 : alpha);
    if (localLightPos0.w != 0.0) {
        point = saturate(lightContribution(position, normal, vertexTint.rgb, lightingBase(),
            localLightPos0.xyz, lightDiffuse0.rgb, lightAmbient0.rgb, lightAttenuation0.xyz));
        coverage = float2(1.0, alpha);
    }
}
