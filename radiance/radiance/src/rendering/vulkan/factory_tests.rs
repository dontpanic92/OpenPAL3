use super::*;

const SYNTHETIC_EFFECT_PROGRAM: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
    id: "test.synthetic_effect",
    vertex_components: crate::rendering::VertexComponents::POSITION
        .union(crate::rendering::VertexComponents::DIFFUSE_ARGB)
        .union(crate::rendering::VertexComponents::TEXCOORD),
    blend_alpha: crate::rendering::BlendAlphaPolicy::StraightAlpha,
    shadow_caster: crate::rendering::ShadowCasterPolicy::CutoutTransformUv,
    color_override: crate::rendering::ColorOverridePolicy::PrelitTintFlag,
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
    shadow_caster: crate::rendering::ShadowCasterPolicy::Standard,
    color_override: crate::rendering::ColorOverridePolicy::Unsupported,
    vulkan: crate::rendering::VulkanProgramArtifacts::Spirv {
        vert: &[],
        frag: &[],
    },
    vitagl: crate::rendering::VitaGlProgramArtifacts::Unsupported,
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
    use crate::rendering::{BlendMode, MaterialParams, ProgramSpec, ShaderProgram};
    for (program, supports_color) in [
        (ProgramSpec::Builtin(ShaderProgram::TexturedNoLight), true),
        (ProgramSpec::Builtin(ShaderProgram::TexturedLightmap), true),
        (ProgramSpec::Builtin(ShaderProgram::Pal3Actor), false),
        (ProgramSpec::Custom(&SYNTHETIC_EFFECT_PROGRAM), true),
        (ProgramSpec::Custom(&SYNTHETIC_PLAIN_PROGRAM), false),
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
    let material = MaterialDef::builder(ShaderProgram::TexturedNoLight)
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
    use crate::rendering::{MipmapMode, SamplerDef, ShaderProgram, TextureStore};
    let texture = TextureStore::get_or_update_straight("test::quad-sampler-cache", || {
        Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
    });
    let identity = |sampler| {
        MaterialIdentity::from(
            &MaterialDef::builder(ShaderProgram::Pal3Quad)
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
        MaterialDef::builder(crate::rendering::ShaderProgram::Pal3Prop)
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
    use crate::rendering::{SamplerDef, ShaderProgram, TextureAnimation, TextureStore};

    let texture =
        |name| TextureStore::get_or_update_straight(name, || Some(image::RgbaImage::new(1, 1)));
    let first = texture("test::pol-cache-first");
    let second = texture("test::pol-cache-second");
    let third = texture("test::pol-cache-third");
    let base = MaterialDef::builder(ShaderProgram::Pal3Lightmap)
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
fn cvd_material_preserves_straight_color_for_native_two_pass_shader() {
    let mut tga = vec![0u8; 18];
    tga[2] = 2;
    tga[12] = 1;
    tga[14] = 1;
    tga[16] = 32;
    tga[17] = 0x28;
    tga.extend([100, 150, 200, 128]);
    let material =
        crate::rendering::Pal3PropMaterialDef::create("test::cvd-material-straight", |_| {
            Some(std::io::Cursor::new(tga))
        });
    material.textures()[0].with_image(|image| {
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
            pal3_actor_diffuse: [0.5, 0.8, 1., 1.],
            ..base
        },
        MaterialParams {
            pal3_light_sample: Some([0.; 3]),
            ..base
        },
        MaterialParams {
            pal3_vertex_color: true,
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
    use crate::rendering::{GradientYMaterialDef, ShaderProgram};

    let base = MaterialParams::default();
    let baseline = MaterialIdentity::from(
        &MaterialDef::builder(ShaderProgram::TexturedLightmap)
            .params(base)
            .build(),
    );

    let variants: &[(&str, MaterialParams)] = &[
        ("tint", MaterialParams { tint: [0.5, 1., 1., 1.], ..base }),
        ("ambient", MaterialParams { ambient: [0.2; 4], ..base }),
        ("pal5_skin_ambient", MaterialParams { pal5_skin_ambient: Some([0.3; 3]), ..base }),
        ("pal5_skin_alpha_split", MaterialParams { pal5_skin_alpha_split: Some(128), ..base }),
        ("emissive", MaterialParams { emissive: [0.1, 0.2, 0.3, 1.0], ..base }),
        ("light_positions", MaterialParams { light_positions: [[1., 2., 3., 1.], [0.; 4]], ..base }),
        ("light_colors", MaterialParams { light_colors: [[0.5; 4], [0.; 4]], ..base }),
        ("light_ambient", MaterialParams { light_ambient: [[0.2; 4], [0.; 4]], ..base }),
        ("light_attenuation", MaterialParams { light_attenuation: [[0.5, 0.1, 0., 0.], [1., 0., 0., 0.]], ..base }),
        ("pal3_actor_diffuse", MaterialParams { pal3_actor_diffuse: [0.8; 4], ..base }),
        ("pal3_light_sample", MaterialParams { pal3_light_sample: Some([1., 2., 3.]), ..base }),
        ("pal3_vertex_color", MaterialParams { pal3_vertex_color: true, ..base }),
        ("pal3_node_opacity", MaterialParams { pal3_node_opacity: Some(0.5), ..base }),
        ("alpha_ref", MaterialParams { alpha_ref: 0.25, ..base }),
        ("intensity", MaterialParams { intensity: 1.5, ..base }),
        ("ambient_floor", MaterialParams { ambient_floor: 0.0, ..base }),
        ("uv_scale", MaterialParams { uv_scale: [2.0, 1.0], ..base }),
        ("uv_offset", MaterialParams { uv_offset: [0.25, 0.0], ..base }),
        ("fog_exempt", MaterialParams { fog_exempt: true, ..base }),
        ("after_water", MaterialParams { after_water: true, ..base }),
        ("render_last", MaterialParams { render_last: true, ..base }),
        ("visibility_background", MaterialParams { visibility_background: true, ..base }),
        ("casts_shadow", MaterialParams { casts_shadow: true, ..base }),
        ("shadow_alpha_ref", MaterialParams { shadow_alpha_ref: 0.4, ..base }),
    ];

    for (field, params) in variants {
        let identity = MaterialIdentity::from(
            &MaterialDef::builder(ShaderProgram::TexturedLightmap)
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
