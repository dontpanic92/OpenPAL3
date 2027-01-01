uniform sampler2D texSampler : TEXUNIT0;

float4 main(float3 maskInput : TEXCOORD0) {
    float3 shadow = tex2D(texSampler, maskInput.xy).rgb * maskInput.z;
    return float4(shadow, 0.0);
}
