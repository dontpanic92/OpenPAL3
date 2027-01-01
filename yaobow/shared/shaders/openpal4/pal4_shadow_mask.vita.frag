uniform sampler2D texSampler : TEXUNIT0;

float4 main(float2 uv : TEXCOORD0) {
    float opacity = tex2D(texSampler, uv).a;
    if (opacity <= 0.0) {
        discard;
    }
    return float4(0.0, 0.0, 0.0, opacity);
}
