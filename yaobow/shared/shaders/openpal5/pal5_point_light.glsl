// PAL5 uploads a zero directional floor for ordinary point lights, so its
// raw-dot times max(1 / distance - 1 / radius, 0) reduces to this form.
vec3 pal5PointLight(vec3 normal, vec3 worldPos, vec4 lightPos, vec3 lightColor) {
    vec3 delta = lightPos.xyz - worldPos;
    float distance = length(delta);
    if (distance == 0.0 || lightPos.w <= 0.0) {
        return vec3(0.0);
    }

    float attenuation = lightPos.w >= 1.0e18 ? 1.0 : max(1.0 - distance / lightPos.w, 0.0);
    return lightColor * max(dot(normal, delta) / distance, 0.0) * attenuation;
}
