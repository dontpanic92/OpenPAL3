// Sample one CSM cascade with PAL5's 3x3 bilinear-weighted PCF kernel.
float sampleCascadeBilinearPcf(vec3 worldPos, int cascade) {
    vec4 lp = vec4(worldPos, 1.0) * perFrameUbo.lightViewProj[cascade];
    vec3 proj = lp.xyz / lp.w;
    vec2 uv = proj.xy * 0.5 + 0.5;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || proj.z <= 0.0 || proj.z >= 1.0) {
        return 1.0;
    }
    float currentDepth = proj.z - perFrameUbo.shadowParams.y;
    float texel = perFrameUbo.shadowParams.z * max(perFrameUbo.shadowParams.w, 1.0);
    vec2 f = fract(uv / texel);
    float wx[3] = float[3]((1.0 - f.x) * 0.5, 0.5, f.x * 0.5);
    float wy[3] = float[3]((1.0 - f.y) * 0.5, 0.5, f.y * 0.5);
    float visible = 0.0;
    for (int y = -1; y <= 1; y++) {
        float row = 0.0;
        for (int x = -1; x <= 1; x++) {
            float closest = texture(shadowMap, vec3(uv + vec2(x, y) * texel, float(cascade))).r;
            row += (currentDepth <= closest ? 1.0 : 0.0) * wx[x + 1];
        }
        visible += row * wy[y + 1];
    }
    return visible;
}

float cascadedSunVisibility(vec3 worldPos, float viewZ) {
    if (viewZ > perFrameUbo.cascadeSplits.z) return 1.0;
    int cascade = viewZ <= perFrameUbo.cascadeSplits.x ? 0
        : viewZ <= perFrameUbo.cascadeSplits.y ? 1 : 2;
    float vis = sampleCascadeBilinearPcf(worldPos, cascade);
    if (cascade < 2) {
        float splitFar = perFrameUbo.cascadeSplits[cascade];
        float blendZone = splitFar * perFrameUbo.cascadeSplits.w;
        if (viewZ > splitFar - blendZone) {
            float t = clamp((viewZ - (splitFar - blendZone)) / max(blendZone, 1e-4), 0.0, 1.0);
            float nextVis = sampleCascadeBilinearPcf(worldPos, cascade + 1);
            vis = mix(vis, nextVis, t);
        }
    }
    return vis;
}
