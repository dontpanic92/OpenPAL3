uniform float4x4 modelMatrix;
uniform float4x4 viewMatrix;
uniform float4x4 projectionMatrix;
uniform float4 uvTransform;
uniform float4 sceneAmbient;
uniform float4 materialSurface;
uniform float4 vertexTint;

void main(
    float3 position,
    float2 texcoord,
    float4 diffuse,
    float2 out out_texcoord : TEXCOORD0,
    float4 out out_diffuse : TEXCOORD1,
    float out out_view_depth : TEXCOORD2,
    float4 out gl_Position : POSITION
) {
    float4 viewPosition = mul(viewMatrix, mul(modelMatrix, float4(position, 1.0f)));
    gl_Position = mul(projectionMatrix, viewPosition);
    out_view_depth = -viewPosition.z;
    out_texcoord = texcoord * uvTransform.xy + uvTransform.zw;

    float4 prelight = diffuse.bgra;
    bool skin = materialSurface.y > 0.5f;
    bool skinPrelit = materialSurface.y > 1.5f;
    float4 lit = float4(sceneAmbient.rgb * materialSurface.x, skinPrelit ? prelight.a : 1.0f);
    if (!skin || skinPrelit) {
        lit.rgb += prelight.rgb;
    }
    if (materialSurface.z < 0.5f) {
        lit *= vertexTint;
    }
    out_diffuse = saturate(lit);
}
