uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;
uniform float4 uvTransform;
uniform float4 uvCross;

void main(
	float3 position,
	float2 texcoord,
	float2 out out_texcoord : TEXCOORD0,
	float4 out gl_Position : POSITION
) {
	float4 mvPosition = mul(viewMatrix, mul(modelMatrix,float4(position, 1.0f)));
	gl_Position = mul(projectionMatrix, mvPosition);
	out_texcoord = texcoord * uvTransform.xy + uvTransform.zw + texcoord.yx * uvCross.xy;
}
