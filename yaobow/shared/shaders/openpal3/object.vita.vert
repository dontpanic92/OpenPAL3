uniform float4 vertexTint;
uniform float4 materialDiffuse;
uniform float4 drawParams;

void main(float3 position, float3 normal, float2 texcoord,
#ifdef PRELIT
          float4 diffuse,
#endif
          float2 out uv : TEXCOORD0, float4 out color : TEXCOORD1,
          float2 out fog : TEXCOORD2, float4 out clip : POSITION) {
    float4 world = mul(modelMatrix, float4(position, 1.0));
    float4 view = mul(viewMatrix, world);
    clip = mul(projectionMatrix, view);
    uv = texcoord * uvTransform.xy + uvTransform.zw;
    bool prelit = false;
#ifdef PRELIT
    prelit = drawParams.z != 0.0;
#endif
    fog = float2(-view.z, vertexFog(world.y, -view.z, !prelit || customFogParams.w != 0.0));
#ifdef PRELIT
    if (prelit) {
        color = diffuse.bgra;
    } else {
        float opacity = drawParams.y < 0.0 ? 1.0 : drawParams.y;
        color = float4(vertexLight(position, normal, vertexTint.rgb, lightingBase()),
                       saturate(vertexTint.a * opacity));
    }
#elif defined(ACTOR)
    #ifndef MV3
    normal = normalize(normal);
    #endif
    color = float4(vertexLight(position, normal, materialDiffuse.rgb, lightingBase()) * vertexTint.rgb,
                   vertexTint.a);
#else
    color = float4(vertexLight(position, normal, vertexTint.rgb, lightingBase()), vertexTint.a);
#endif
}
