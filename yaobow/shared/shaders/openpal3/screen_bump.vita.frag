uniform sampler2D texSampler : TEXUNIT0;
uniform sampler2D texSampler2 : TEXUNIT1;

float4 main(float2 uv : TEXCOORD0) {
    float2 bump = (tex2D(texSampler2, uv).rg * 255.0 - 128.0) / 128.0;
    float2 sampleUv = saturate(uv + bump * 0.01);
    return float4(tex2D(texSampler, float2(sampleUv.x, 1.0 - sampleUv.y)).rgb, 1.0);
}
