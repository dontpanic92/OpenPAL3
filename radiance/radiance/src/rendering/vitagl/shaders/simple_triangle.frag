uniform sampler2D texSampler: TEXUNIT0;
uniform float alphaRef;

float4 main(
	float2 texcoord : TEXCOORD0
) {
	float4 color = tex2D(texSampler, texcoord);
	if (color.a < alphaRef) {
        discard;
	}

	return color;
}
