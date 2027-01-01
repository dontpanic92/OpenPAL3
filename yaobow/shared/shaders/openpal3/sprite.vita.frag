uniform sampler2D texSampler : TEXUNIT0;
uniform float4 materialTint;
uniform float4 customFogColor;

float4 main(float2 uv : TEXCOORD0, float visibility : TEXCOORD1) {
    float4 color = tex2D(texSampler, uv);
#ifdef ROLE_SHADOW
    return float4(lerp(customFogColor.rgb, color.rgb, visibility), color.a);
#else
    return color * materialTint;
#endif
}
