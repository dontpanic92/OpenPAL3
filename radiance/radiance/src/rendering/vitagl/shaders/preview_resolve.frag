uniform sampler2D texSampler : TEXUNIT0;

float4 main(float2 uv : TEXCOORD0) {
    float4 color = tex2D(texSampler, uv);
    return color.a > 0.0 ? float4(saturate(color.rgb / color.a), color.a) : float4(0.0, 0.0, 0.0, 0.0);
}
