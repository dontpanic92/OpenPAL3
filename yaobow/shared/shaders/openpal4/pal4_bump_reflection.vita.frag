uniform sampler2D texSampler : TEXUNIT0;
uniform sampler2D texSampler2 : TEXUNIT1;
uniform sampler2D texSampler3 : TEXUNIT2;
uniform float4 materialTint;
uniform float4 materialParams;
uniform float4 fragmentSurface;

float4 main(
    float2 uv : TEXCOORD0,
    float3 tangentLight : TEXCOORD1,
    float3 reflectionU : TEXCOORD2,
    float3 reflectionV : TEXCOORD3,
    float viewDepth : TEXCOORD4
) {
    float4 base = tex2D(texSampler, uv);
    float alpha = base.a * materialTint.a;
    if (alpha < materialParams.x) {
        discard;
    }
    float3 n = tex2D(texSampler2, uv).rgb * 2.0f - 1.0f;
    float lambert = saturate(dot(n, tangentLight));
    float3 lit = saturate(materialTint.rgb * (fragmentSurface.x + fragmentSurface.y * lambert));
    float2 reflectedUv = float2(dot(n, reflectionU), dot(n, reflectionV)) * 0.5f + 0.5f;
    float3 reflection = tex2D(texSampler3, reflectedUv).rgb * fragmentSurface.z;
    float3 rgb = fragmentSurface.w > 0.5f
        ? base.rgb * (lit + reflection)
        : base.rgb * lit + reflection;
    return applyFog(float4(saturate(rgb), alpha), viewDepth);
}
