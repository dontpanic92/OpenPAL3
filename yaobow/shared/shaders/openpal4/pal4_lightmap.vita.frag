uniform sampler2D texSampler : TEXUNIT0;
uniform sampler2D texSampler2 : TEXUNIT1;
uniform float4 materialTint;
uniform float4 materialParams;

float4 main(
    float2 uv : TEXCOORD0,
    float2 lightmapUv : TEXCOORD1,
    float4 prelight : TEXCOORD2,
    float viewDepth : TEXCOORD3
) {
    float4 baked = tex2D(texSampler, lightmapUv);
    float4 diffuse = tex2D(texSampler2, uv);
    float4 color = saturate(diffuse * baked * prelight * (1.0f + materialParams.y) * materialTint);
    if (materialParams.x > 0.0f ? color.a < materialParams.x : materialParams.w > 0.5f && color.a <= 0.0f) {
        discard;
    }
    return applyFog(color, viewDepth);
}
