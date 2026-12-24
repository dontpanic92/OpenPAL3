use super::*;

const SYNTHETIC_EFFECT_PROGRAM: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
    id: "test.synthetic_effect",
    vertex_components: crate::rendering::VertexComponents::POSITION
        .union(crate::rendering::VertexComponents::DIFFUSE_ARGB)
        .union(crate::rendering::VertexComponents::TEXCOORD),
    blend_alpha: crate::rendering::BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: crate::rendering::BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: crate::rendering::ShadowCasterPolicy::CutoutTransformUv,
    color_override: crate::rendering::ColorOverridePolicy::PrelitTintFlag,
    surface_role: crate::rendering::SurfaceRole::Standard,
    custom_spec_constants: &[],
    vulkan: crate::rendering::VulkanProgramArtifacts::Spirv {
        vert: &[],
        frag: &[],
    },
    vitagl: crate::rendering::VitaGlProgramArtifacts::Unsupported,
};

const SYNTHETIC_PLAIN_PROGRAM: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
    id: "test.synthetic_plain",
    vertex_components: crate::rendering::VertexComponents::POSITION
        .union(crate::rendering::VertexComponents::TEXCOORD),
    blend_alpha: crate::rendering::BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: crate::rendering::BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: crate::rendering::ShadowCasterPolicy::Standard,
    color_override: crate::rendering::ColorOverridePolicy::Unsupported,
    surface_role: crate::rendering::SurfaceRole::Standard,
    custom_spec_constants: &[],
    vulkan: crate::rendering::VulkanProgramArtifacts::Spirv {
        vert: &[],
        frag: &[],
    },
    vitagl: crate::rendering::VitaGlProgramArtifacts::Unsupported,
};

const SYNTHETIC_ACTOR_PROGRAM: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
    id: "test.synthetic_actor",
    vertex_components: crate::rendering::VertexComponents::POSITION
        .union(crate::rendering::VertexComponents::NORMAL)
        .union(crate::rendering::VertexComponents::TEXCOORD),
    blend_alpha: crate::rendering::BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: crate::rendering::BillboardMode::None,
    supports_actor_alpha_tint: true,
    uses_instance_lights: true,
    shadow_caster: crate::rendering::ShadowCasterPolicy::Standard,
    color_override: crate::rendering::ColorOverridePolicy::Unsupported,
    surface_role: crate::rendering::SurfaceRole::Standard,
    custom_spec_constants: &[],
    vulkan: crate::rendering::VulkanProgramArtifacts::Spirv {
        vert: &[],
        frag: &[],
    },
    vitagl: crate::rendering::VitaGlProgramArtifacts::FallbackTextured,
};

#[test]
fn effect_material_cache_separates_fog_and_ordering_states() {
    let identities = [
        (false, false, false),
        (false, false, true),
        (false, true, false),
        (true, false, false),
        (true, false, true),
    ]
    .map(|(fog_exempt, after_water, render_last)| {
        MaterialIdentity::from(
            &MaterialDef::builder(&SYNTHETIC_EFFECT_PROGRAM)
                .params(MaterialParams {
                    fog_exempt,
                    after_water,
                    render_last,
                    ..Default::default()
                })
                .build(),
        )
    });
    for (index, identity) in identities.iter().enumerate() {
        assert!(identities[..index].iter().all(|other| other != identity));
    }
}

#[test]
fn synthetic_custom_programs_have_distinct_keys_and_identities() {
    let effect = MaterialDef::builder(&SYNTHETIC_EFFECT_PROGRAM).build();
    let plain = MaterialDef::builder(&SYNTHETIC_PLAIN_PROGRAM).build();
    assert_eq!(effect.program(), &SYNTHETIC_EFFECT_PROGRAM);
    assert_eq!(plain.program(), &SYNTHETIC_PLAIN_PROGRAM);
    assert_ne!(effect.key(), plain.key());
    assert!(MaterialIdentity::from(&effect) != MaterialIdentity::from(&plain));
}

#[test]
fn model_colors_require_verified_blend_semantics_without_changing_actor_alpha() {
    use crate::rendering::{
        BlendMode, MaterialParams, ProgramSpec, TEXTURED_LIGHTMAP_PROGRAM,
        TEXTURED_NO_LIGHT_PROGRAM,
    };
    for (program, supports_color) in [
        (ProgramSpec::from(&TEXTURED_NO_LIGHT_PROGRAM), true),
        (ProgramSpec::from(&TEXTURED_LIGHTMAP_PROGRAM), true),
        (ProgramSpec::from(&SYNTHETIC_ACTOR_PROGRAM), false),
        (ProgramSpec::from(&SYNTHETIC_EFFECT_PROGRAM), true),
        (ProgramSpec::from(&SYNTHETIC_PLAIN_PROGRAM), false),
    ] {
        for blend in [
            BlendMode::Opaque,
            BlendMode::AlphaTest,
            BlendMode::AlphaBlend,
            BlendMode::Additive,
            BlendMode::Multiply,
        ] {
            let material = MaterialDef::builder(program).blend(blend).build();
            assert_eq!(
                VulkanMaterial::supports_color_override(
                    material.program_spec(),
                    material.blend(),
                    material.params(),
                ),
                supports_color && !matches!(blend, BlendMode::Multiply)
            );
        }
    }
    let material = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
        .params(MaterialParams {
            tint: [1., 1., 1., 0.5],
            ..Default::default()
        })
        .build();
    assert!(!VulkanMaterial::supports_color_override(
        material.program_spec(),
        material.blend(),
        material.params(),
    ));
}

#[test]
fn material_cache_separates_inherited_quad_sampler_states() {
    use crate::rendering::{MipmapMode, SamplerDef, TextureStore};
    let texture = TextureStore::get_or_update_straight("test::quad-sampler-cache", || {
        Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
    });
    let identity = |sampler| {
        MaterialIdentity::from(
            &MaterialDef::builder(&SYNTHETIC_EFFECT_PROGRAM)
                .textures_with_samplers(vec![texture.clone()], vec![sampler])
                .build(),
        )
    };
    let baseline = identity(SamplerDef::DEFAULT);
    for sampler in [
        SamplerDef {
            anisotropy: false,
            ..SamplerDef::DEFAULT
        },
        SamplerDef {
            mipmap_mode: MipmapMode::Disabled,
            ..SamplerDef::DEFAULT
        },
        SamplerDef::UI,
    ] {
        assert!(identity(sampler) != baseline);
    }
    assert!(identity(SamplerDef::default()) == baseline);
}

#[test]
fn material_cache_separates_straight_and_premultiplied_textures() {
    use crate::rendering::TextureStore;
    let name = "test::material-alpha-encoding";
    let image = || {
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([200, 150, 100, 128]),
        ))
    };
    let straight = TextureStore::get_or_update_straight(name, image);
    let premultiplied = TextureStore::get_or_update(name, image);
    let material = |texture| {
        MaterialDef::builder(&SYNTHETIC_PLAIN_PROGRAM)
            .textures_with_samplers(vec![texture], vec![crate::rendering::SamplerDef::default()])
            .build()
    };
    assert!(
        MaterialIdentity::from(&material(straight))
            != MaterialIdentity::from(&material(premultiplied))
    );
}

#[test]
fn material_cache_separates_pol_sequences_with_the_same_first_frame() {
    use crate::rendering::{SamplerDef, TextureAnimation, TextureStore};

    let texture =
        |name| TextureStore::get_or_update_straight(name, || Some(image::RgbaImage::new(1, 1)));
    let first = texture("test::pol-cache-first");
    let second = texture("test::pol-cache-second");
    let third = texture("test::pol-cache-third");
    let base = MaterialDef::builder(&SYNTHETIC_PLAIN_PROGRAM)
        .textures_with_samplers(vec![first.clone(), first], vec![SamplerDef::DEFAULT; 2])
        .build();
    let animation = |slot, ms: u32, frames: Vec<_>| {
        MaterialIdentity::from(&base.clone().with_texture_animation(TextureAnimation {
            slot,
            frame_ms: ms.try_into().unwrap(),
            frames: frames.into(),
        }))
    };
    let baseline = animation(1, 50, vec![second.clone(), third.clone()]);
    assert!(MaterialIdentity::from(&base) != baseline);
    assert!(animation(0, 50, vec![second.clone(), third.clone()]) != baseline);
    assert!(animation(1, 100, vec![second.clone(), third.clone()]) != baseline);
    assert!(animation(1, 50, vec![third, second]) != baseline);
}

#[test]
fn straight_texture_preserves_unpremultiplied_color() {
    let mut tga = vec![0u8; 18];
    tga[2] = 2;
    tga[12] = 1;
    tga[14] = 1;
    tga[16] = 32;
    tga[17] = 0x28;
    tga.extend([100, 150, 200, 128]);
    let texture = crate::rendering::TextureStore::get_or_update_straight(
        "test::cvd-material-straight",
        || {
            image::load_from_memory_with_format(&tga, image::ImageFormat::Tga)
                .ok()
                .map(|img| img.to_rgba8())
        },
    );
    texture.with_image(|image| {
        let rgba = image.unwrap().get_pixel(0, 0).0;
        assert_eq!(rgba, [200, 150, 100, 128]);
        let alpha = rgba[3] as f32 / 255.;
        let blended = [rgba[0], rgba[1], rgba[2]].map(|c| c as f32 * alpha);
        for (actual, expected) in blended.iter().zip([100.39216, 75.29412, 50.19608]) {
            assert!((actual - expected).abs() < 1e-5);
        }
    });
}

#[test]
fn material_cache_separates_native_colors_emission_strength_and_selected_lights() {
    let base = MaterialParams::default();
    let variants = [
        MaterialParams {
            ambient: [0.1; 4],
            ..base
        },
        MaterialParams {
            emissive: [0.2, 0.3, 0.4, 0.7],
            ..base
        },
        MaterialParams {
            emissive: [0., 0., 0., 0.7],
            ..base
        },
        MaterialParams {
            light_positions: [[0.; 4], [50., 60., 70., 1.]],
            ..base
        },
        MaterialParams {
            light_colors: [[0.; 4], [0.2, 0.3, 0.4, 1.]],
            ..base
        },
        MaterialParams {
            light_ambient: [[0.; 4], [0.2, 0.3, 0.4, 1.]],
            ..base
        },
        MaterialParams {
            light_attenuation: [[1., 0., 0., 0.], [0.01, 0.01, 0., 0.]],
            ..base
        },
        MaterialParams {
            custom_diffuse: [0.5, 0.8, 1., 1.],
            ..base
        },
        MaterialParams {
            light_sample_point: Some([0.; 3]),
            ..base
        },
        MaterialParams {
            uses_vertex_color: true,
            ..base
        },
    ];
    let baseline = MaterialParamsBits::from(&base);
    for params in variants {
        assert!(baseline != MaterialParamsBits::from(&params));
    }
}

#[test]
fn material_cache_does_not_share_leaf_shadow_policy() {
    let base = MaterialParams {
        casts_shadow: true,
        shadow_alpha_ref: 0.8,
        ..Default::default()
    };
    for modified in [
        MaterialParams {
            casts_shadow: false,
            ..base
        },
        MaterialParams {
            shadow_alpha_ref: 0.0,
            ..base
        },
    ] {
        assert!(MaterialParamsBits::from(&base) != MaterialParamsBits::from(&modified));
    }
}

#[test]
fn material_identity_distinguishes_every_material_params_field() {
    use crate::rendering::{GradientYMaterialDef, TEXTURED_LIGHTMAP_PROGRAM};

    let base = MaterialParams::default();
    let baseline = MaterialIdentity::from(
        &MaterialDef::builder(&TEXTURED_LIGHTMAP_PROGRAM)
            .params(base)
            .build(),
    );

    let variants: &[(&str, MaterialParams)] = &[
        (
            "tint",
            MaterialParams {
                tint: [0.5, 1., 1., 1.],
                ..base
            },
        ),
        (
            "ambient",
            MaterialParams {
                ambient: [0.2; 4],
                ..base
            },
        ),
        (
            "ambient_override",
            MaterialParams {
                ambient_override: Some([0.3; 3]),
                ..base
            },
        ),
        (
            "two_pass_alpha_split",
            MaterialParams {
                two_pass_alpha_split: Some(128),
                ..base
            },
        ),
        (
            "emissive",
            MaterialParams {
                emissive: [0.1, 0.2, 0.3, 1.0],
                ..base
            },
        ),
        (
            "light_positions",
            MaterialParams {
                light_positions: [[1., 2., 3., 1.], [0.; 4]],
                ..base
            },
        ),
        (
            "light_colors",
            MaterialParams {
                light_colors: [[0.5; 4], [0.; 4]],
                ..base
            },
        ),
        (
            "light_ambient",
            MaterialParams {
                light_ambient: [[0.2; 4], [0.; 4]],
                ..base
            },
        ),
        (
            "light_attenuation",
            MaterialParams {
                light_attenuation: [[0.5, 0.1, 0., 0.], [1., 0., 0., 0.]],
                ..base
            },
        ),
        (
            "custom_diffuse",
            MaterialParams {
                custom_diffuse: [0.8; 4],
                ..base
            },
        ),
        (
            "light_sample_point",
            MaterialParams {
                light_sample_point: Some([1., 2., 3.]),
                ..base
            },
        ),
        (
            "uses_vertex_color",
            MaterialParams {
                uses_vertex_color: true,
                ..base
            },
        ),
        (
            "custom_opacity",
            MaterialParams {
                custom_opacity: Some(0.5),
                ..base
            },
        ),
        (
            "alpha_ref",
            MaterialParams {
                alpha_ref: 0.25,
                ..base
            },
        ),
        (
            "intensity",
            MaterialParams {
                intensity: 1.5,
                ..base
            },
        ),
        (
            "ambient_floor",
            MaterialParams {
                ambient_floor: 0.0,
                ..base
            },
        ),
        (
            "uv_scale",
            MaterialParams {
                uv_scale: [2.0, 1.0],
                ..base
            },
        ),
        (
            "uv_offset",
            MaterialParams {
                uv_offset: [0.25, 0.0],
                ..base
            },
        ),
        (
            "fog_exempt",
            MaterialParams {
                fog_exempt: true,
                ..base
            },
        ),
        (
            "after_water",
            MaterialParams {
                after_water: true,
                ..base
            },
        ),
        (
            "render_last",
            MaterialParams {
                render_last: true,
                ..base
            },
        ),
        (
            "visibility_background",
            MaterialParams {
                visibility_background: true,
                ..base
            },
        ),
        (
            "casts_shadow",
            MaterialParams {
                casts_shadow: true,
                ..base
            },
        ),
        (
            "shadow_alpha_ref",
            MaterialParams {
                shadow_alpha_ref: 0.4,
                ..base
            },
        ),
    ];

    for (field, params) in variants {
        let identity = MaterialIdentity::from(
            &MaterialDef::builder(&TEXTURED_LIGHTMAP_PROGRAM)
                .params(*params)
                .build(),
        );
        assert!(
            identity != baseline,
            "MaterialIdentity failed to distinguish MaterialParams::{field}"
        );
    }

    // GradientY reuses `intensity` for `y_min` and `ambient_floor` for `y_max`.
    let grad_a = MaterialIdentity::from(&GradientYMaterialDef::create(0.0, 10.0));
    let grad_b = MaterialIdentity::from(&GradientYMaterialDef::create(5.0, 10.0));
    assert!(grad_a != grad_b);
}
