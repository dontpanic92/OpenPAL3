layout(location = 3) in uint firstJointIndex;

struct ShadowJoint {
    vec4 rowX;
    vec4 rowY;
    vec4 rowZ;
    vec4 divisor;
};

layout(std430, set = 1, binding = 1) readonly buffer FirstJointShadowPalette {
    ShadowJoint joints[];
} shadowPalette;

vec3 firstJointShadowPosition(vec3 position) {
    if (firstJointIndex >= pc.jointCount) {
        return position;
    }
    ShadowJoint joint = shadowPalette.joints[pc.paletteBase + firstJointIndex];
    // Match the CPU skin matrix's position transform and cached divisor.
    precise vec3 posed = position.x * vec3(joint.rowX.x, joint.rowY.x, joint.rowZ.x);
    posed += position.y * vec3(joint.rowX.y, joint.rowY.y, joint.rowZ.y);
    posed += position.z * vec3(joint.rowX.z, joint.rowY.z, joint.rowZ.z);
    posed += vec3(joint.rowX.w, joint.rowY.w, joint.rowZ.w);
    return posed / joint.divisor.x;
}
