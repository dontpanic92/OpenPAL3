uniform sampler2D texSampler : TEXUNIT0;
uniform sampler2D texSampler2 : TEXUNIT1;
uniform float alphaRef;
uniform float4 fragmentDrawParams;

float4 main(float4 uv : TEXCOORD0, float3 point : TEXCOORD1,
            float2 coverage : TEXCOORD2, float2 fog : TEXCOORD3) {
    float4 lightmap = tex2D(texSampler, uv.zw);
    float4 base = tex2D(texSampler2, uv.xy);
    bool doubleAlpha = coverage.x > 0.0 || (alphaRef < 0.0 && fragmentDrawParams.x == 0.0);
    float alpha = saturate((doubleAlpha ? 2.0 : 1.0) * lightmap.a * base.a * coverage.y);
    if (alpha < alphaRef || (fragmentDrawParams.x > 0.0 && alpha <= 0.0)) {
        discard;
    }
    float3 rgb = saturate(2.0 * saturate(lightmap.rgb + point) * base.rgb);
    return float4(applyFog(rgb, fog.x, fog.y), alpha);
}
