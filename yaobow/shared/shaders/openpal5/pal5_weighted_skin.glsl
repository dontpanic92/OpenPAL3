layout(location = 3) in uvec4 skinJointIndices;
layout(location = 4) in vec4 skinWeights;

struct SkinJoint {
    vec4 rowX;
    vec4 rowY;
    vec4 rowZ;
    vec4 divisor;
};

layout(std430, set = 1, binding = 1) readonly buffer SkinPalette {
    SkinJoint joints[];
} skinPalette;

void pal5WeightedSkin(uint base, uint influenceCount, vec3 bindPosition, vec3 bindNormal,
                      out vec3 posedPosition, out vec3 posedNormal) {
    // Admission must guarantee valid indices for active slots, affine
    // joints and finite nonnegative weights summing to one within 1e-4.
    mat3x4 rows = mat3x4(vec4(0.0), vec4(0.0), vec4(0.0));
    if (influenceCount == 1) {
        SkinJoint joint = skinPalette.joints[base + skinJointIndices.x];
        rows = mat3x4(joint.rowX, joint.rowY, joint.rowZ);
    } else {
        for (uint i = 0; i < 4; ++i) {
            float weight = skinWeights[i];
            if (weight == 0.0) {
                continue;
            }
            SkinJoint joint = skinPalette.joints[base + skinJointIndices[i]];
            rows += mat3x4(joint.rowX, joint.rowY, joint.rowZ) * weight;
        }
    }

    posedPosition = vec4(bindPosition, 1.0) * rows;
    vec3 direction = vec4(bindNormal, 0.0) * rows;
    float lengthSquared = dot(direction, direction);
    posedNormal = lengthSquared > 1e-12 ? direction * inversesqrt(lengthSquared) : bindNormal;
}
