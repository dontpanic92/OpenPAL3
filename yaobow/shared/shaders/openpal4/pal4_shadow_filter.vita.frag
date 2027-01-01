uniform sampler2D texSampler : TEXUNIT0;
uniform float2 sampleOffset;
uniform float invertInput;

float4 main(float2 uv : TEXCOORD0) {
    float2 sampleUV = uv + sampleOffset;
    float4 mask = tex2D(texSampler, float2(sampleUV.x, 1.0 - sampleUV.y));
    return lerp(mask, 1.0 - mask, invertInput);
}
