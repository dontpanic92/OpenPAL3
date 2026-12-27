layout(set = 1, binding = 0) uniform PerInstanceUbo {
    mat4 model;
    vec4 pal3LightData[8];
    vec4 crownDirection;
    vec4 treeRootExtent;
    vec4 treeWind;
#ifdef PAL5_WEIGHTED_SKIN
    // This slot is quad eye/depth data for quad programs, never for skins.
    uvec4 skinPaletteRange;
#endif
} perInstanceUbo;

vec3 treeWindCorrection(vec3 world) {
    vec4 rootExtent = perInstanceUbo.treeRootExtent;
    vec4 direction = perInstanceUbo.treeWind;
    if (direction.w == 0.0) {
        return vec3(0.0);
    }
    // The CPU has already moved the card by its anchor's wind displacement.
    // Recover the unswayed vertex offset and apply only the difference.
    vec3 offset = abs(world - rootExtent.xyz - direction.xyz * rootExtent.w);
    float extent = 0.5 * offset.x + offset.y;
    return direction.xyz * (extent - rootExtent.w);
}
