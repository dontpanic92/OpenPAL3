uniform sampler2D texSampler : TEXUNIT0;
uniform float alphaRef;

float4 main(float2 uv : TEXCOORD0, float4 color : TEXCOORD1, float2 fog : TEXCOORD2) {
    float4 sampled = tex2D(texSampler, uv);
    float4 result = sampled * color;
#ifdef ACTOR
    if (sampled.a < alphaRef) {
#else
    if (result.a < alphaRef) {
#endif
        discard;
    }
    return float4(applyFog(result.rgb, fog.x, fog.y), result.a);
}
