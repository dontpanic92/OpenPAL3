uniform sampler2D texSampler : TEXUNIT0;
uniform float alphaRef;

float4 main(
    float2 texcoord : TEXCOORD0,
    float4 diffuse : TEXCOORD1
) {
    float4 color = tex2D(texSampler, texcoord) * diffuse;
    if (color.a < alphaRef) {
        discard;
    }
    return color;
}
