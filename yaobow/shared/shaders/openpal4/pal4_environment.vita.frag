uniform sampler2D texSampler : TEXUNIT0;
uniform sampler2D texSampler2 : TEXUNIT1;
uniform float4 materialTint;
uniform float4 materialParams;
uniform float4 fragmentSurface;

float4 main(
    float2 baseUv : TEXCOORD0,
    float2 envUv : TEXCOORD1,
    float4 diffuse : TEXCOORD2,
    float viewDepth : TEXCOORD3
) {
    bool overlay = fragmentSurface.y == 2.0f;
    float4 color;
    if (overlay) {
        color = tex2D(texSampler2, envUv);
        color.rgb *= fragmentSurface.z;
    } else {
        color = tex2D(texSampler, baseUv) * diffuse;
        if (fragmentSurface.y == 1.0f) {
            if (materialTint.a == 1.0f) {
                color.rgb = saturate(color.rgb + tex2D(texSampler2, envUv).rgb * fragmentSurface.z);
            } else if (color.a <= 0.0f) {
                discard;
            }
        }
    }
    if (color.a < materialParams.x) {
        discard;
    }
    return applyFogTo(color, viewDepth, overlay ? float3(0, 0, 0) : fogColor.rgb);
}
