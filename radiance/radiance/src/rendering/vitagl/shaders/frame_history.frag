uniform sampler2D texSampler : TEXUNIT0;
uniform float historyAlpha;

float4 main(float2 uv : TEXCOORD0) {
    return float4(tex2D(texSampler, float2(uv.x, 1.0 - uv.y)).rgb, historyAlpha);
}
