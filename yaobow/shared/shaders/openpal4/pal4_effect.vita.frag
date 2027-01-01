uniform sampler2D texSampler : TEXUNIT0;
uniform float4 materialTint;
uniform float4 materialParams;

float4 main(
    float2 texcoord : TEXCOORD0,
    float4 diffuse : TEXCOORD1,
    float viewDepth : TEXCOORD2
) {
    float4 color = tex2D(texSampler, texcoord) * diffuse;
    if (materialParams.z > 0.5f) {
        color *= materialTint;
    }
    if (color.a < materialParams.x) {
        discard;
    }
    return applyFog(color, viewDepth);
}
