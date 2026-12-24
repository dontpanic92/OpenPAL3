// Represent the horizontal atlas in array storage without losing taps that
// cross from one tile into its neighbor. Only the active square in each
// layer is rasterized; the rest of the physical layer must not be sampled.
float projectedShadowTap(ivec2 texel, int size, int count, float depth) {
    int x = clamp(texel.x, 0, size * count - 1);
    int y = clamp(texel.y, 0, size - 1);
    float closest = texelFetch(shadowMap, ivec3(x % size, y, x / size), 0).r;
    return depth <= closest ? 1.0 : 0.0;
}

vec3 projectedShadowUv(vec3 worldPos, int region) {
    vec4 clip = vec4(worldPos, 1.0) * perFrameUbo.lightViewProj[region];
    return vec3(clip.xy * 0.5 + 0.5, clip.z);
}

float projectedShadowFilter(vec3 uvz, int region, int count, int taps) {
    int size = int(round(1.0 / perFrameUbo.shadowParams.z));
    vec2 pixel = uvz.xy * float(size);
    vec2 f = fract(pixel);
    ivec2 origin = ivec2(floor(pixel)) + ivec2(region * size, 0);
    float visible = 0.0;
    for (int y = 0; y < taps; y++) {
        float wy = y == 0 ? 1.0 - f.y : (y == taps - 1 ? f.y : 1.0);
        for (int x = 0; x < taps; x++) {
            float wx = x == 0 ? 1.0 - f.x : (x == taps - 1 ? f.x : 1.0);
            visible += wx * wy * projectedShadowTap(origin + ivec2(x, y), size, count, uvz.z);
        }
    }
    float weightSum = float(taps - 1);
    return visible / (weightSum * weightSum);
}

float projectedSunVisibility(vec3 worldPos, float viewZ, bool terrain, bool harborGloss,
                             int skinTaps) {
    vec3 profile = perFrameUbo.cascadeSplits.xyz;
    if (viewZ >= profile.y) return 1.0;
    int count = int(profile.z);
    float visible = 1.0;
    float blend = 1.0;
    int sampled = 0;
    for (int region = 0; region < count; region++) {
        vec3 uvz = projectedShadowUv(worldPos, region);
        vec2 edge = abs(uvz.xy - 0.5);
        float margin = 0.5 - max(edge.x, edge.y);
        if (margin < 0.0) continue;

        float nextBlend = max(1.0 - margin * 5.0, 0.0);
        if (terrain) {
            uvz.z = clamp(uvz.z, 0.0, 1.0);
            visible = projectedShadowFilter(uvz, region, count, 3);
            if (region + 1 < count && nextBlend > 0.0) {
                vec3 next = projectedShadowUv(worldPos, region + 1);
                if (all(greaterThanEqual(next.xy, vec2(0.0))) && all(lessThanEqual(next.xy, vec2(1.0)))) {
                    next.z = clamp(next.z, 0.0, 1.0);
                    visible = mix(visible, projectedShadowFilter(next, region + 1, count, 2), nextBlend);
                }
            }
            break;
        }
        // normalmap_sm4p uses a 4x4 filter and subtracts c6.w before comparing depth.
        float minBlend = 0.0;
        if (skinTaps == 4) {
            minBlend = 0.0005;
            uvz.z = clamp(uvz.z - minBlend, 0.0, 1.0);
        } else if (skinTaps == 3) {
            minBlend = 0.01; // sm.psh c1.w; plain skin leaves projected depth unchanged.
        }
        if (harborGloss) uvz.z = clamp(uvz.z, 0.0, 1.0);
        int taps = skinTaps == 4 ? 4 : 3;
        visible = mix(visible, projectedShadowFilter(uvz, region, count, taps), blend);
        blend = nextBlend;
        if (++sampled == 2 || blend <= minBlend) break;
    }

    // Retail skin and authored gloss upload a fixed fade width, not a fraction of the range.
    float fadeStart = (skinTaps != 0 || harborGloss) ? profile.y - 200.0 : profile.x;
    float fade = clamp((viewZ - fadeStart) / (profile.y - fadeStart), 0.0, 1.0);
    return mix(visible, 1.0, fade);
}

float projectedSunVisibility(vec3 worldPos, float viewZ, bool terrain, bool harborGloss) {
    return projectedSunVisibility(worldPos, viewZ, terrain, harborGloss, 0);
}

float projectedSunVisibility(vec3 worldPos, float viewZ, bool terrain) {
    return projectedSunVisibility(worldPos, viewZ, terrain, false);
}
