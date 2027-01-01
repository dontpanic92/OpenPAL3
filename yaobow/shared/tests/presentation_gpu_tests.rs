//! Real Vulkan GPU pixel-readback regression tests for per-game presentation
//! modules (`openpal3`, `openpal4`/`compat::rw`, `openpal5`) and authoritative
//! `FramePlan` execution.
//!
//! Run on a host with a Vulkan ICD / MoltenVK:
//!   DYLD_LIBRARY_PATH="/opt/homebrew/lib:$DYLD_LIBRARY_PATH" \
//!     cargo test -p shared --all-features --test presentation_gpu_tests -- --ignored --nocapture

use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IEntity, IEntityExt, IScene, ISceneExt};
use radiance::math::Vec3;
use radiance::rendering::{
    BlendMode, CullMode, DefaultScenePreparer, DepthMode, HeadlessSceneRenderer, MaterialDef,
    MaterialParams, PreparedDraw, PreparedView, ProgramSpec, ScenePrepareContext, ScenePreparer,
    SimpleMaterialDef, TextureStore, VertexBuffer, VertexComponents,
};
use radiance::scene::{CoreEntity, CoreScene, SceneLight, SceneLightShading, SceneLighting};

fn solid_rgba(r: u8, g: u8, b: u8, a: u8) -> image::RgbaImage {
    image::RgbaImage::from_pixel(4, 4, image::Rgba([r, g, b, a]))
}

/// Full-screen-filling quad in front of a default camera looking down `-Z`
/// from `(0, 0, 5)` toward `(0, 0, 0)`.
fn make_quad_pos_norm_uv(z: f32) -> (VertexBuffer, Vec<u32>) {
    let components =
        VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD;
    // 4 vertices: pos(3) + normal(3) + uv(2) = 8 f32s
    let verts: [[f32; 8]; 4] = [
        [-20.0, -20.0, z, 0.0, 0.0, 1.0, 0.0, 1.0],
        [20.0, -20.0, z, 0.0, 0.0, 1.0, 1.0, 1.0],
        [20.0, 20.0, z, 0.0, 0.0, 1.0, 1.0, 0.0],
        [-20.0, 20.0, z, 0.0, 0.0, 1.0, 0.0, 0.0],
    ];
    let bytes: Vec<u8> = verts
        .iter()
        .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes()))
        .collect();
    let vb = VertexBuffer::new_with_data_blob(components, bytes);
    let indices = vec![0, 1, 2, 0, 2, 3];
    (vb, indices)
}

fn make_quad_pos_norm_uv_uv2(z: f32) -> (VertexBuffer, Vec<u32>) {
    let components = VertexComponents::POSITION
        | VertexComponents::NORMAL
        | VertexComponents::TEXCOORD
        | VertexComponents::TEXCOORD2;
    let verts: [[f32; 10]; 4] = [
        [-20.0, -20.0, z, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0],
        [20.0, -20.0, z, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        [20.0, 20.0, z, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0],
        [-20.0, 20.0, z, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
    ];
    let bytes: Vec<u8> = verts
        .iter()
        .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes()))
        .collect();
    let vb = VertexBuffer::new_with_data_blob(components, bytes);
    let indices = vec![0, 1, 2, 0, 2, 3];
    (vb, indices)
}

fn make_quad_pos_diffuse_uv(z: f32, rgba: [u8; 4], with_normal: bool) -> (VertexBuffer, Vec<u32>) {
    let mut components =
        VertexComponents::POSITION | VertexComponents::TEXCOORD | VertexComponents::DIFFUSE_ARGB;
    if with_normal {
        components |= VertexComponents::NORMAL;
    }
    let argb: u32 = ((rgba[3] as u32) << 24)
        | ((rgba[0] as u32) << 16)
        | ((rgba[1] as u32) << 8)
        | (rgba[2] as u32);
    let corners: [([f32; 3], [f32; 2]); 4] = [
        ([-20.0, -20.0, z], [0.0, 1.0]),
        ([20.0, -20.0, z], [1.0, 1.0]),
        ([20.0, 20.0, z], [1.0, 0.0]),
        ([-20.0, 20.0, z], [0.0, 0.0]),
    ];
    let mut vb = VertexBuffer::new(components, 4);
    for (i, (pos, uv)) in corners.into_iter().enumerate() {
        vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| *p = pos);
        if with_normal {
            vb.set_component(i, VertexComponents::NORMAL, |n: &mut [f32; 3]| {
                *n = [0.0, 0.0, 1.0]
            });
        }
        vb.set_component(i, VertexComponents::TEXCOORD, |t: &mut [f32; 2]| *t = uv);
        vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| *c = argb);
    }
    let indices = vec![0, 1, 2, 0, 2, 3];
    (vb, indices)
}

fn setup_camera(scene: &ComRc<IScene>) {
    let mut cam = scene.camera_mut();
    cam.set_fov43(std::f32::consts::FRAC_PI_4);
    cam.set_aspect(1.0);
    cam.transform_mut()
        .set_position(&Vec3::new(0.0, 0.0, 20.0))
        .look_at(&Vec3::new(0.0, 0.0, 0.0));
}

fn attach_quad(
    renderer: &HeadlessSceneRenderer,
    scene: &ComRc<IScene>,
    name: &str,
    vb: VertexBuffer,
    indices: Vec<u32>,
    material: &MaterialDef,
) -> ComRc<IEntity> {
    let entity = CoreEntity::create(name.to_string(), true);
    let factory = renderer.factory();
    let ro = factory.create_render_object(vb, indices, material, false);
    let rc = factory.create_rendering_component(vec![ro]);
    entity.set_rendering_component(Some(Rc::new(rc)));
    scene.add_entity(entity.clone());
    scene.update(0.0);
    entity
}

fn center_pixel(rgba: &[u8], width: u32, height: u32) -> [u8; 4] {
    let x = width / 2;
    let y = height / 2;
    let idx = ((y * width + x) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

fn constant_edge_uv_quad(z: f32) -> (VertexBuffer, Vec<u32>) {
    let mut vb = VertexBuffer::new(VertexComponents::POSITION | VertexComponents::TEXCOORD, 4);
    for (i, [x, y]) in [[-20., -20.], [20., -20.], [20., 20.], [-20., 20.]]
        .into_iter()
        .enumerate()
    {
        vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
            *p = [x, y, z];
        });
        vb.set_component(i, VertexComponents::TEXCOORD, |uv: &mut [f32; 2]| {
            *uv = [1.0, 1.0];
        });
    }
    (vb, vec![0, 1, 2, 0, 2, 3])
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn gpu_stage_zero_inheritance_keeps_each_axis_without_overriding_authored_draws() {
    use radiance::rendering::{
        AddressMode, MipmapMode, SamplerDef, StageZeroAddressing, TEXTURED_NO_LIGHT_PROGRAM,
    };

    struct DrawInOrder;
    impl ScenePreparer for DrawInOrder {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            use radiance::rendering::{
                DepthPolicy, DrawListKind, FramePass, FramePlan, LoadOp, RenderTargetId,
            };
            assert_eq!(ctx.candidates.len(), 3);
            let mut order: Vec<_> = (0..ctx.candidates.len()).collect();
            order.sort_by_key(|&index| ctx.candidates[index].entity_index);
            let mut plan = FramePlan::new();
            for index in 0..ctx.candidates.len() {
                plan.push(FramePass::DrawRange {
                    label: "stage_zero_state",
                    target: RenderTargetId::PrimaryColor,
                    reads: Vec::new(),
                    load_op: if index == 0 {
                        LoadOp::Clear
                    } else {
                        LoadOp::Load
                    },
                    depth: if index == 0 {
                        DepthPolicy::Clear
                    } else {
                        DepthPolicy::Preserve
                    },
                    list: DrawListKind::Main,
                    range: index..index + 1,
                });
            }
            PreparedView {
                custom_draws: Some(
                    order
                        .into_iter()
                        .map(|candidate_index| PreparedDraw { candidate_index })
                        .collect(),
                ),
                secondary_views: Vec::new(),
                plan,
            }
        }
    }

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
    let edges = TextureStore::get_or_update_opaque("test::stage-zero-edges", || {
        Some(image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba([255 * x as u8, 255 * y as u8, 16, 255])
        }))
    });
    let other = TextureStore::get_or_update_opaque("test::stage-zero-previous", || {
        Some(solid_rgba(30, 30, 255, 255))
    });
    let wrap = SamplerDef {
        anisotropy: false,
        mipmap_mode: MipmapMode::Disabled,
        ..SamplerDef::DEFAULT
    };
    let make_material = |sampler, addressing| {
        MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
            .textures_with_samplers(vec![edges.clone()], vec![sampler])
            .blend(BlendMode::Opaque)
            .depth(DepthMode::TestWrite)
            .cull(CullMode::None)
            .build()
            .with_stage_zero_addressing(addressing)
    };
    let inherited = make_material(wrap, StageZeroAddressing::Inherited);
    let unbound = make_material(wrap, StageZeroAddressing::Unbound).with_texture(0, other.clone());
    let authored = make_material(wrap, StageZeroAddressing::Authored);
    let mut render = |prefix_sampler, final_material: &MaterialDef| {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(DrawInOrder));
        let prefix = make_material(prefix_sampler, StageZeroAddressing::Authored)
            .with_texture(0, other.clone());
        for (index, material) in [&prefix, &unbound, final_material].into_iter().enumerate() {
            let (vb, indices) = constant_edge_uv_quad(index as f32);
            attach_quad(
                &renderer,
                &scene,
                &format!("sampler witness {index}"),
                vb,
                indices,
                material,
            );
        }
        center_pixel(
            &renderer.render_scene_rgba(&scene, [0., 0., 1., 1.]),
            64,
            64,
        )
    };
    let clamp_u = SamplerDef {
        address_u: AddressMode::Clamp,
        ..wrap
    };
    let clamp_v = SamplerDef {
        address_v: AddressMode::Clamp,
        ..wrap
    };
    let u = render(clamp_u, &inherited);
    let v = render(clamp_v, &inherited);
    let rigid = render(clamp_u, &authored);
    assert!(
        u[0] > 245 && (120..=135).contains(&u[1]),
        "{u:?} {v:?} {rigid:?}"
    );
    assert!(v[1] > 245 && (120..=135).contains(&v[0]), "{v:?}");
    assert!(
        rigid[..2].iter().all(|c| (120..=135).contains(c)),
        "{rigid:?}"
    );
    assert_eq!([u[2], v[2], rigid[2]], [16; 3]);
}

#[test]
#[ignore]
fn gpu_frame_plan_reordering_and_omission_are_authoritative() {
    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let recorded_counts = || {
        let metrics = radiance::perf::snapshot();
        [
            "vulkan.bucket_record.indexed_draws",
            "vulkan.bucket_record.pipeline_binds",
        ]
        .map(|name| {
            metrics
                .iter()
                .find_map(|(metric, stat)| match stat {
                    radiance::perf::MetricSnapshot::Counter { total, .. } if *metric == name => {
                        Some(*total)
                    }
                    _ => None,
                })
                .unwrap_or_default()
        })
    };
    let [draws_before, binds_before] = recorded_counts();

    struct ReverseOrderPreparer;
    impl ScenePreparer for ReverseOrderPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut view = DefaultScenePreparer.prepare_view(ctx);
            let draws: Vec<PreparedDraw> = (0..ctx.candidates.len())
                .rev()
                .map(|candidate_index| PreparedDraw { candidate_index })
                .collect();
            view.custom_draws = Some(draws);
            view
        }
    }

    struct OmitIndexPreparer {
        skip_index: usize,
    }
    impl ScenePreparer for OmitIndexPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            use radiance::rendering::{
                DepthPolicy, DrawListKind, FramePass, FramePlan, LoadOp, RenderTargetId,
            };
            let draws: Vec<PreparedDraw> = (0..ctx.candidates.len())
                .filter(|&idx| idx != self.skip_index)
                .map(|candidate_index| PreparedDraw { candidate_index })
                .collect();
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "main_omitted",
                target: RenderTargetId::PrimaryColor,
                reads: Vec::new(),
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..draws.len(),
            });
            PreparedView {
                custom_draws: Some(draws),
                secondary_views: Vec::new(),
                plan,
            }
        }
    }

    let make_two_quad_scene = |renderer: &HeadlessSceneRenderer| -> ComRc<IScene> {
        let scene = CoreScene::create();
        setup_camera(&scene);
        let (vb1, idx1) = make_quad_pos_norm_uv(0.0);
        let mat_red =
            SimpleMaterialDef::create_with_image("red_fp", Some(solid_rgba(255, 0, 0, 255)))
                .with_blend(BlendMode::Opaque)
                .with_depth(DepthMode::Disabled)
                .with_cull(CullMode::None);
        attach_quad(renderer, &scene, "red_quad", vb1, idx1, &mat_red);

        let (vb2, idx2) = make_quad_pos_norm_uv(0.0);
        let mat_blue =
            SimpleMaterialDef::create_with_image("blue_fp", Some(solid_rgba(0, 0, 255, 255)))
                .with_blend(BlendMode::Opaque)
                .with_depth(DepthMode::Disabled)
                .with_cull(CullMode::None);
        attach_quad(renderer, &scene, "blue_quad", vb2, idx2, &mat_blue);
        scene
    };

    // 1. Default order draws candidate 0 then candidate 1, so candidate 1 wins.
    let scene_default = make_two_quad_scene(&renderer);
    let px_default = center_pixel(
        &renderer.render_scene_rgba(&scene_default, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    let default_is_blue = px_default[2] > 200 && px_default[0] < 30;
    let default_is_red = px_default[0] > 200 && px_default[2] < 30;
    assert!(
        default_is_blue || default_is_red,
        "default order should render either pure red or pure blue, got {px_default:?}"
    );

    // 2. Reversing FramePlan order on the SAME scene must flip the winning pixel color!
    scene_default
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(ReverseOrderPreparer));
    let px_rev = center_pixel(
        &renderer.render_scene_rgba(&scene_default, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_ne!(
        px_rev, px_default,
        "reversed FramePlan order must flip the winning quad color"
    );

    // 3. Omitting candidate 1 (the default winner) with an updated 0..1 DrawRange
    //    must flip the rendered pixel to candidate 0's color (matching `px_rev`).
    scene_default
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(OmitIndexPreparer { skip_index: 1 }));
    let px_omit_winner = center_pixel(
        &renderer.render_scene_rgba(&scene_default, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_eq!(
        px_omit_winner, px_rev,
        "omitting the winning candidate must reveal candidate 0's color"
    );
    assert_ne!(
        px_omit_winner, px_default,
        "omitting the winning candidate must change the rendered pixel"
    );

    // 4. Omitting candidate 0 (the default loser) with an updated 0..1 DrawRange
    //    must preserve candidate 1's color (`px_default`).
    scene_default
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(OmitIndexPreparer { skip_index: 0 }));
    let px_omit_loser = center_pixel(
        &renderer.render_scene_rgba(&scene_default, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_eq!(
        px_omit_loser, px_default,
        "omitting candidate 0 must leave candidate 1's color"
    );
    if radiance::perf::enabled() {
        let [draws, binds] = recorded_counts();
        assert_eq!([draws - draws_before, binds - binds_before], [6, 4]);
    }
}

#[test]
#[ignore]
fn gpu_invalid_frame_plan_is_rejected() {
    use radiance::rendering::{
        DepthPolicy, DrawListKind, FramePass, FramePlan, FramePlanError, LoadOp, RenderTargetId,
    };

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    let scene = CoreScene::create();
    setup_camera(&scene);
    let (vb1, idx1) = make_quad_pos_norm_uv(0.0);
    let mat_red = SimpleMaterialDef::create_with_image("inv_red", Some(solid_rgba(255, 0, 0, 255)))
        .with_blend(BlendMode::Opaque)
        .with_depth(DepthMode::Disabled)
        .with_cull(CullMode::None);
    attach_quad(&renderer, &scene, "q1", vb1, idx1, &mat_red);
    let (vb2, idx2) = make_quad_pos_norm_uv(0.0);
    let mat_blue =
        SimpleMaterialDef::create_with_image("inv_blue", Some(solid_rgba(0, 0, 255, 255)))
            .with_blend(BlendMode::Opaque)
            .with_depth(DepthMode::Disabled)
            .with_cull(CullMode::None);
    attach_quad(&renderer, &scene, "q2", vb2, idx2, &mat_blue);

    // 1. Stale 0..2 range with only 1 custom draw -> OutOfBoundsDrawRange.
    struct StaleRangePreparer;
    impl ScenePreparer for StaleRangePreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut view = DefaultScenePreparer.prepare_view(ctx);
            view.custom_draws = Some(vec![PreparedDraw { candidate_index: 0 }]);
            view
        }
    }
    scene
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(StaleRangePreparer));
    let err = renderer
        .try_render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0])
        .expect_err("stale 0..2 range over 1 custom draw must fail validation");
    assert!(
        matches!(
            err,
            FramePlanError::OutOfBoundsDrawRange {
                end: 2,
                available: 1,
                ..
            }
        ),
        "expected OutOfBoundsDrawRange {{ end: 2, available: 1 }}, got {err:?}"
    );

    // 2. Out-of-bounds candidate_index -> InvalidCandidateIndex.
    struct BadCandidatePreparer;
    impl ScenePreparer for BadCandidatePreparer {
        fn prepare_view(&self, _ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "bad_cand",
                target: RenderTargetId::PrimaryColor,
                reads: Vec::new(),
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..1,
            });
            PreparedView {
                custom_draws: Some(vec![PreparedDraw {
                    candidate_index: 99,
                }]),
                secondary_views: Vec::new(),
                plan,
            }
        }
    }
    scene
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(BadCandidatePreparer));
    let err = renderer
        .try_render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0])
        .expect_err("candidate_index 99 must fail validation");
    assert!(
        matches!(
            err,
            FramePlanError::InvalidCandidateIndex {
                candidate_index: 99,
                candidate_count: 2,
                ..
            }
        ),
        "expected InvalidCandidateIndex, got {err:?}"
    );

    // 3. Unsupported shadow pass on BASIC_OFFSCREEN -> UnsupportedOperation.
    struct ShadowOnOffscreenPreparer;
    impl ScenePreparer for ShadowOnOffscreenPreparer {
        fn prepare_view(&self, _ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "shadow",
                target: RenderTargetId::ShadowMap,
                reads: Vec::new(),
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::ShadowCascade(0),
                range: 0..0,
            });
            PreparedView {
                custom_draws: None,
                secondary_views: Vec::new(),
                plan,
            }
        }
    }
    scene
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(ShadowOnOffscreenPreparer));
    let err = renderer
        .try_render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0])
        .expect_err("shadow pass on BASIC_OFFSCREEN must fail validation");
    assert!(
        matches!(err, FramePlanError::UnsupportedOperation { .. }),
        "expected UnsupportedOperation, got {err:?}"
    );
}

#[test]
#[ignore]
fn gpu_headless_factory_outlives_renderer_safely() {
    let factory = {
        let renderer = HeadlessSceneRenderer::try_new(64, 64)
            .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
        renderer.factory()
    };
    // Renderer is dropped here; factory's OwnedCommandPool + Device + Allocator
    // must remain valid for subsequent upload batches and resource creation.
    let batch = radiance::rendering::UploadBatchGuard::try_new(&factory).unwrap();
    let (vb, idx) = make_quad_pos_norm_uv(0.0);
    let mat =
        SimpleMaterialDef::create_with_image("post_drop_mat", Some(solid_rgba(12, 34, 56, 255)));
    let _ro = factory.create_render_object(vb, idx, &mat, false);
    batch.finish().unwrap();
}

#[test]
#[ignore]
fn gpu_conflicting_program_descriptor_panics_before_material_cache_hit() {
    use radiance::rendering::{
        BlendAlphaPolicy, MaterialDef, ProgramDesc, TEXTURED_LIGHTMAP_PROGRAM,
    };

    static CONFLICTING_PROGRAM: ProgramDesc = ProgramDesc {
        blend_alpha: BlendAlphaPolicy::StraightAlpha,
        ..TEXTURED_LIGHTMAP_PROGRAM
    };

    let renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let factory = renderer.factory();
    let (vb1, idx1) = make_quad_pos_norm_uv(0.0);
    let mat1 = MaterialDef::builder(&TEXTURED_LIGHTMAP_PROGRAM)
        .blend(BlendMode::Opaque)
        .depth(DepthMode::Disabled)
        .cull(CullMode::None)
        .build();
    let _ro1 = factory.create_render_object(vb1, idx1, &mat1, false);

    // Same MaterialIdentity (same ProgramKey id, same blend/depth/cull, empty textures),
    // but a conflicting ProgramDesc on that ProgramKey must panic even though
    // `material_cache` already holds an entry for that identity.
    let (vb2, idx2) = make_quad_pos_norm_uv(0.0);
    let mat2 = MaterialDef::builder(&CONFLICTING_PROGRAM)
        .blend(BlendMode::Opaque)
        .depth(DepthMode::Disabled)
        .cull(CullMode::None)
        .build();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ro2 = factory.create_render_object(vb2, idx2, &mat2, false);
    }));
    assert!(
        result.is_err(),
        "conflicting ProgramDesc with same ProgramKey must panic before material_cache hit"
    );
}

#[test]
#[ignore]
fn gpu_frame_plan_independent_clear_and_depth_clear_are_authoritative() {
    use radiance::rendering::{
        DepthPolicy, DrawListKind, FramePass, FramePlan, FramePlanError, LoadOp, PreparedDraw,
        PreparedView, RenderTargetId, ScenePrepareContext, ScenePreparer,
    };

    struct TwoPassPreparer {
        second_load: LoadOp,
        second_depth: DepthPolicy,
        second_target: RenderTargetId,
        second_empty: bool,
    }
    impl ScenePreparer for TwoPassPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut order: Vec<usize> = (0..ctx.candidates.len()).collect();
            // Sort by entity insertion order so pass 1 always draws near_red (0) and pass 2 draws far_blue (1).
            order.sort_by_key(|&i| ctx.candidates[i].entity_index);
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "pass-1",
                target: RenderTargetId::PrimaryColor,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..1,
            });
            plan.push(FramePass::DrawRange {
                label: "pass-2",
                target: self.second_target,
                reads: vec![],
                load_op: self.second_load,
                depth: self.second_depth,
                list: DrawListKind::Main,
                range: if self.second_empty { 1..1 } else { 1..2 },
            });
            PreparedView {
                custom_draws: Some(
                    order
                        .into_iter()
                        .map(|candidate_index| PreparedDraw { candidate_index })
                        .collect(),
                ),
                secondary_views: vec![],
                plan,
            }
        }
    }

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    let make_scene = |renderer: &HeadlessSceneRenderer| {
        let scene = CoreScene::create();
        setup_camera(&scene);
        // Camera sits at z = +20 looking toward z = 0, so z = +2.0 is closer than z = -2.0.
        // Entity 0: near red quad (z = +2.0) with depth test+write.
        let (vb_near, idx_near) = make_quad_pos_norm_uv(2.0);
        let mat_near = SimpleMaterialDef::create_with_image(
            "near_red_mat",
            Some(solid_rgba(240, 20, 20, 255)),
        );
        attach_quad(renderer, &scene, "near_red", vb_near, idx_near, &mat_near);

        // Entity 1: far blue quad (z = -2.0) with depth test+write.
        let (vb_far, idx_far) = make_quad_pos_norm_uv(-2.0);
        let mat_far = SimpleMaterialDef::create_with_image(
            "far_blue_mat",
            Some(solid_rgba(20, 40, 240, 255)),
        );
        attach_quad(renderer, &scene, "far_blue", vb_far, idx_far, &mat_far);
        scene
    };

    // 1. Pass 2 preserves color + depth -> near red occludes far blue.
    let scene_preserve = make_scene(&renderer);
    scene_preserve
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(TwoPassPreparer {
            second_load: LoadOp::Load,
            second_depth: DepthPolicy::Preserve,
            second_target: RenderTargetId::PrimaryColor,
            second_empty: false,
        }));
    let px_preserve = center_pixel(
        &renderer.render_scene_rgba(&scene_preserve, [0.1, 0.2, 0.3, 1.0]),
        64,
        64,
    );
    assert!(
        px_preserve[0] > 180 && px_preserve[2] < 80,
        "DepthPolicy::Preserve must keep near red over far blue, got {:?}",
        px_preserve
    );

    // 2. Pass 2 clears depth -> far blue now passes depth test and overwrites near red.
    let scene_depth_clear = make_scene(&renderer);
    scene_depth_clear
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(TwoPassPreparer {
            second_load: LoadOp::Load,
            second_depth: DepthPolicy::Clear,
            second_target: RenderTargetId::PrimaryColor,
            second_empty: false,
        }));
    let px_depth_clear = center_pixel(
        &renderer.render_scene_rgba(&scene_depth_clear, [0.1, 0.2, 0.3, 1.0]),
        64,
        64,
    );
    assert!(
        px_depth_clear[2] > 180 && px_depth_clear[0] < 80,
        "DepthPolicy::Clear on pass 2 must allow far blue to overwrite near red, got {:?}",
        px_depth_clear
    );

    // 3. Pass 2 requests LoadOp::Clear with an empty range -> clears color back to clear_color.
    let scene_color_clear = make_scene(&renderer);
    scene_color_clear
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(TwoPassPreparer {
            second_load: LoadOp::Clear,
            second_depth: DepthPolicy::Preserve,
            second_target: RenderTargetId::PrimaryColor,
            second_empty: true,
        }));
    let px_color_clear = center_pixel(
        &renderer.render_scene_rgba(&scene_color_clear, [0.0, 0.8, 0.0, 1.0]),
        64,
        64,
    );
    assert!(
        px_color_clear[1] > 160 && px_color_clear[0] < 40,
        "LoadOp::Clear on pass 2 must clear prior red draw back to green clear_color, got {:?}",
        px_color_clear
    );

    // 4. Mixing PrimaryColor and SceneColor targets is rejected at compile time.
    let scene_mixed = make_scene(&renderer);
    scene_mixed
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(TwoPassPreparer {
            second_load: LoadOp::Clear,
            second_depth: DepthPolicy::Clear,
            second_target: RenderTargetId::SceneColor,
            second_empty: false,
        }));
    let err = renderer
        .try_render_scene_rgba(&scene_mixed, [0.0, 0.0, 0.0, 1.0])
        .unwrap_err();
    assert!(
        matches!(err, FramePlanError::UnsupportedOperation { .. }),
        "expected UnsupportedOperation for mixed targets, got {:?}",
        err
    );
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore]
fn gpu_pal3_transparent_actors_write_coverage_before_blending() {
    use radiance::rendering::{
        DepthPolicy, DrawListKind, FramePass, FramePlan, LoadOp, RenderTargetId,
    };
    use shared::openpal3::presentation::programs::{
        PAL3_MSH_ACTOR_PROGRAM, PAL3_MV3_ACTOR_PROGRAM,
    };

    struct InsertionOrder;
    impl ScenePreparer for InsertionOrder {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut indices: Vec<_> = (0..ctx.candidates.len()).collect();
            indices.sort_by_key(|&i| ctx.candidates[i].entity_index);
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "actor_alpha_coverage",
                target: RenderTargetId::PrimaryColor,
                reads: Vec::new(),
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..indices.len(),
            });
            PreparedView {
                custom_draws: Some(
                    indices
                        .into_iter()
                        .map(|candidate_index| PreparedDraw { candidate_index })
                        .collect(),
                ),
                secondary_views: Vec::new(),
                plan,
            }
        }
    }

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
    let mut render = |front_alpha: u8, back_alpha: u8, back_z: f32, middle: Option<BlendMode>| {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(InsertionOrder));
        scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
        for (color, z, program, blend) in [
            (
                [255, 0, 0, front_alpha],
                0.,
                &PAL3_MV3_ACTOR_PROGRAM,
                Some(BlendMode::AlphaBlend),
            ),
            ([0, 0, 255, 0], -3., &PAL3_MSH_ACTOR_PROGRAM, middle),
            (
                [0, 255, 0, back_alpha],
                back_z,
                &PAL3_MV3_ACTOR_PROGRAM,
                Some(BlendMode::AlphaBlend),
            ),
        ] {
            let Some(blend) = blend else { continue };
            let [r, g, b, a] = color;
            let name = format!("pal3-alpha-{r}-{g}-{a}");
            let tex = TextureStore::get_or_update_straight(&name, || Some(solid_rgba(r, g, b, a)));
            let material = MaterialDef::builder(program)
                .textures(vec![tex])
                .blend(blend)
                .cull(CullMode::None)
                .build();
            let params = MaterialParams {
                strict_alpha_coverage: (blend == BlendMode::AlphaBlend).then_some(245),
                ..*material.params()
            };
            let (vb, idx) = make_quad_pos_norm_uv(z);
            attach_quad(
                &renderer,
                &scene,
                &name,
                vb,
                idx,
                &material.with_params(params),
            );
        }
        center_pixel(
            &renderer.render_scene_rgba(&scene, [0., 0., 0., 1.]),
            64,
            64,
        )
    };

    let covered = render(245, 255, -1., None);
    assert_eq!(
        &covered[..3],
        &[255, 0, 0],
        "coverage must replace RGB and occlude the back draw"
    );
    let layered = render(244, 245, -1., None);
    assert!(
        layered[0] > 0 && layered[1] > 0,
        "{layered:?}: the rear coverage must precede the front blend"
    );
    assert_eq!(
        render(244, 245, -1., Some(BlendMode::AlphaBlend)),
        layered,
        "a different split actor effect must not separate same-effect coverage"
    );
    assert_eq!(
        &render(244, 245, -1., Some(BlendMode::Opaque))[..3],
        &[0, 255, 0],
        "a non-split draw remains an ordering boundary"
    );
    let coplanar = render(244, 245, 0., None);
    assert_eq!(
        &coplanar[..3],
        &[0, 255, 0],
        "the blended pass must reject equal depth"
    );
    let both_blended = render(128, 128, -1., None);
    assert!(
        both_blended[0] > 0 && both_blended[1] > 0,
        "{both_blended:?}: the front blend must not write depth"
    );
    let transparent = render(0, 245, -1., None);
    assert_eq!(&transparent[..3], &[0, 255, 0]);
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore]
fn gpu_pal3_msh_alpha_override_modulates_coverage_and_clears() {
    use shared::openpal3::presentation::programs::PAL3_MSH_ACTOR_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
    let scene = CoreScene::create();
    setup_camera(&scene);
    scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
    let texture =
        TextureStore::get_or_update_straight("pal3-msh-alpha", || Some(solid_rgba(255, 0, 0, 255)));
    let material = MaterialDef::builder(&PAL3_MSH_ACTOR_PROGRAM)
        .textures(vec![texture])
        .blend(BlendMode::Opaque)
        .cull(CullMode::None)
        .build();
    let mut params = *material.params();
    params.tint[3] = 0.99;
    params.strict_alpha_coverage = Some(245);
    let (vb, idx) = make_quad_pos_norm_uv(0.);
    let entity = attach_quad(
        &renderer,
        &scene,
        "MSH actor",
        vb,
        idx,
        &material.with_params(params),
    );
    let component = entity.get_rendering_component().unwrap();
    let object = component.render_objects()[0].as_dyn();
    let mut pixel = || {
        center_pixel(
            &renderer.render_scene_rgba(&scene, [0., 0., 0., 1.]),
            64,
            64,
        )
    };
    let ordinary = pixel();
    assert_eq!(ordinary[0], 255, "ordinary RGB ignores authored opacity");
    assert!(object.set_alpha_override(Some(1.)));
    assert_eq!(pixel()[0], 255, "an active override enables coverage");
    assert!(object.set_alpha_override(Some(0.965)));
    let blended = pixel();
    assert!(
        (242..=244).contains(&blended[0]),
        "{blended:?}: effective alpha must multiply the authored and runtime values"
    );
    assert!(object.set_alpha_override(None));
    assert_eq!(pixel(), ordinary);
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn gpu_pal3_ordinary_actor_writes_straight_color_below_cutout_threshold() {
    use std::io::Cursor;

    use shared::openpal3::presentation::Pal3ActorMaterialDef;

    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(solid_rgba(255, 120, 32, 0))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let read_texture = |_: &str| Some(Cursor::new(png.get_ref().as_slice()));
    let name = "gpu_pal3_ordinary_actor_zero_alpha";
    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
    for material in [
        Pal3ActorMaterialDef::create(name, read_texture),
        Pal3ActorMaterialDef::create_mv3(name, read_texture),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene.set_lighting(SceneLighting::new([1.; 3], Vec::new()));
        let (vb, idx) = make_quad_pos_norm_uv(0.);
        let material = material.with_cull(CullMode::None);
        attach_quad(&renderer, &scene, name, vb, idx, &material);
        let rgba = renderer.render_scene_rgba(&scene, [0., 0., 0., 1.]);
        assert_eq!(&center_pixel(&rgba, 64, 64)[..3], &[255, 120, 32]);
    }
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore]
fn gpu_pal3_lightmap_and_actor_lighting_rules() {
    use shared::openpal3::presentation::programs::{
        PAL3_MSH_ACTOR_PROGRAM, PAL3_MV3_ACTOR_PROGRAM,
    };
    use shared::openpal3::presentation::{
        PAL3_ACTOR_PROGRAM, PAL3_LIGHTMAP_PROGRAM, Pal3ScenePreparer,
    };

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    let mut render_pal3 = |program: ProgramSpec, blend: BlendMode, use_uv2: bool| -> [u8; 4] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(Pal3ScenePreparer));

        let mut lighting = SceneLighting::default();
        lighting.ambient = [0.05, 0.05, 0.05];
        // Light 0: green, affects_baked = true
        lighting.lights.push(SceneLight {
            position: Vec3::new(0.0, 0.0, 15.0),
            color: [0.0, 1.0, 0.0],
            range: [100.0, 200.0],
            shading: Some(SceneLightShading {
                position: Vec3::new(0.0, 0.0, 15.0),
                diffuse: [0.0, 1.0, 0.0],
                ambient: [0.0, 0.0, 0.35],
                specular: Some([0.; 3]),
                attenuation: [1.0, 0.0, 0.0],
                affects_baked: true,
            }),
        });
        // Light 1: red, affects_baked = false
        lighting.lights.push(SceneLight {
            position: Vec3::new(0.0, 0.0, 15.0),
            color: [1.0, 0.0, 0.0],
            range: [100.0, 200.0],
            shading: Some(SceneLightShading {
                position: Vec3::new(0.0, 0.0, 15.0),
                diffuse: [1.0, 0.0, 0.0],
                ambient: [0.0, 0.0, 0.35],
                specular: Some([0.0, 0.0, 0.1]),
                attenuation: [1.0, 0.0, 0.0],
                affects_baked: false,
            }),
        });
        scene.set_lighting(lighting);

        let (mut vb, idx) = if use_uv2 {
            make_quad_pos_norm_uv_uv2(0.0)
        } else {
            make_quad_pos_norm_uv(0.0)
        };
        let mat = if use_uv2 {
            let lm_tex =
                TextureStore::get_or_update("pal3_lm_gray", || Some(solid_rgba(64, 64, 64, 255)));
            let diffuse_tex = TextureStore::get_or_update("white_pal3_lm", || {
                Some(solid_rgba(255, 255, 255, 255))
            });
            MaterialDef::builder(program)
                // pal3_lightmap.frag binds texSampler[0] = lightmap, texSampler[1] = diffuse
                .textures(vec![lm_tex, diffuse_tex])
                .blend(blend)
                .depth(DepthMode::Disabled)
                .cull(CullMode::None)
                .build()
        } else {
            for i in 0..vb.count() {
                vb.set_component(i, VertexComponents::NORMAL, |normal: &mut [f32; 3]| {
                    normal[2] = 0.5;
                });
            }
            SimpleMaterialDef::create_with_image("white_pal3", Some(solid_rgba(255, 255, 255, 255)))
                .with_program(program)
                .with_blend(blend)
                .with_depth(DepthMode::Disabled)
                .with_cull(CullMode::None)
        };
        attach_quad(&renderer, &scene, "quad", vb, idx, &mat);
        center_pixel(
            &renderer.render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0]),
            64,
            64,
        )
    };

    // 1. PAL3_LIGHTMAP_PROGRAM + Opaque: gets green affects_baked light, NOT red non-baked light.
    let px_lm_opaque = render_pal3((&PAL3_LIGHTMAP_PROGRAM).into(), BlendMode::Opaque, true);
    assert!(
        px_lm_opaque[1] > px_lm_opaque[0] + 40,
        "PAL3 lightmap Opaque should be strongly tinted by green affects_baked light, not red non-baked light; got {px_lm_opaque:?}"
    );

    // 2. PAL3_LIGHTMAP_PROGRAM + Screen: ineligible for dynamic instance lights -> neutral gray.
    let px_lm_screen = render_pal3((&PAL3_LIGHTMAP_PROGRAM).into(), BlendMode::Screen, true);
    assert!(
        px_lm_screen[1].abs_diff(px_lm_screen[0]) <= 5,
        "PAL3 lightmap Screen must NOT receive dynamic instance lights; got {px_lm_screen:?}"
    );

    // 3. PAL3_ACTOR_PROGRAM + Opaque: receives BOTH green and red lights.
    let px_actor = render_pal3((&PAL3_ACTOR_PROGRAM).into(), BlendMode::Opaque, false);
    assert!(
        px_actor[0] > 100 && px_actor[1] > 100,
        "PAL3 actor should receive both red and green lights; got {px_actor:?}"
    );
    let px_mv3 = render_pal3((&PAL3_MV3_ACTOR_PROGRAM).into(), BlendMode::Opaque, false);
    assert!(
        (50..=100).contains(&px_mv3[0]) && (50..=100).contains(&px_mv3[1]),
        "The MV3 path should receive both lights without normalizing the blend; got {px_mv3:?}"
    );
    let px_msh = render_pal3((&PAL3_MSH_ACTOR_PROGRAM).into(), BlendMode::Opaque, false);
    assert!((50..=52).contains(&px_mv3[2]), "{px_mv3:?}");
    assert!((50..=52).contains(&px_msh[2]), "{px_msh:?}");
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn gpu_pal3_actor_sampling_distinguishes_msh_clamp_and_mv3_base_level_wrap() {
    use std::io::Cursor;

    use radiance::rendering::SamplerDef;
    use shared::openpal3::presentation::Pal3ActorMaterialDef;

    let stripes = image::RgbaImage::from_fn(256, 4, |x, y| {
        let gray = if x % 4 < 2 { 255 } else { 0 };
        image::Rgba([(y * 85) as u8, gray, gray, 255])
    });
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(stripes)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let read_texture = |_: &str| Some(Cursor::new(png.get_ref().as_slice()));
    let name = "gpu_pal3_actor_minified_stripes";
    let msh = Pal3ActorMaterialDef::create(name, read_texture);
    let mv3 = Pal3ActorMaterialDef::create_mv3(name, read_texture);
    let mipped = Pal3ActorMaterialDef::create_with_sampler(
        name,
        read_texture,
        SamplerDef {
            anisotropy: false,
            ..SamplerDef::DEFAULT
        },
    );

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("headless Vulkan");
    for (material, base_level, clamp) in [
        (msh, true, true),
        (mv3, true, false),
        (mipped, false, false),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene.set_lighting(SceneLighting {
            ambient: [1.0; 3],
            ..Default::default()
        });
        let (mut vb, idx) = make_quad_pos_norm_uv(0.0);
        for i in 0..vb.count() {
            vb.set_component(i, VertexComponents::TEXCOORD, |uv: &mut [f32; 2]| {
                *uv = [0.1 + uv[0] * 16.0, 1.375];
            });
        }
        let params = MaterialParams {
            ambient: [1.0; 4],
            ..*material.params()
        };
        let material = material.with_params(params).with_cull(CullMode::None);
        attach_quad(&renderer, &scene, "minified actor", vb, idx, &material);
        let rgba = renderer.render_scene_rgba(&scene, [1.0, 0.0, 1.0, 1.0]);
        let samples = || (8..56).map(|x| rgba[(32 * 64 + x) * 4 + 1]);
        let min = samples().min().unwrap();
        let max = samples().max().unwrap();
        if clamp {
            assert_eq!(&center_pixel(&rgba, 64, 64)[..3], &[255, 0, 0]);
        } else if base_level {
            assert_eq!(center_pixel(&rgba, 64, 64)[0], 85);
            assert!(min < 20 && max > 235, "base level range: {min}..{max}");
        } else {
            assert!(
                min >= 126 && max <= 129,
                "generated mip range: {min}..{max}"
            );
        }
    }
}

#[cfg(feature = "pal5-runtime")]
#[test]
#[ignore]
fn gpu_pal5_shaders_and_custom_spec_constants_render() {
    use shared::programs::{PAL5_NORMAL_LIT_PROGRAM, PAL5_PRELIT_LIT_PROGRAM};

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    // Render PAL5_PRELIT_LIT_PROGRAM (uses custom specialization constant + custom_frame_params)
    let scene_prelit = CoreScene::create();
    setup_camera(&scene_prelit);
    let mut lighting = SceneLighting::default();
    lighting.ambient = [0.0, 0.0, 0.0];
    shared::openpal5::presentation::set_prelit_colors(
        &mut lighting,
        Some(([0.0, 0.8, 0.0], [0.0, 0.0, 0.0])),
    );
    scene_prelit.set_lighting(lighting);
    let (vb, idx) = make_quad_pos_diffuse_uv(0.0, [0, 200, 0, 255], true);
    let mat_prelit = SimpleMaterialDef::create_with_image(
        "white_pal5_prelit",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_program(&PAL5_PRELIT_LIT_PROGRAM)
    .with_blend(BlendMode::Opaque)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None);
    attach_quad(
        &renderer,
        &scene_prelit,
        "pal5_prelit",
        vb,
        idx,
        &mat_prelit,
    );
    let px_prelit = center_pixel(
        &renderer.render_scene_rgba(&scene_prelit, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert!(
        px_prelit[1] > px_prelit[0].saturating_add(30)
            && px_prelit[1] > px_prelit[2].saturating_add(30),
        "PAL5_PRELIT_LIT_PROGRAM should render green vertex-colored quad, got {px_prelit:?}"
    );

    // Render PAL5_NORMAL_LIT_PROGRAM on the same renderer
    let scene_lit = CoreScene::create();
    setup_camera(&scene_lit);
    let mut lighting = SceneLighting::default();
    lighting.ambient = [0.8, 0.1, 0.1];
    scene_lit.set_lighting(lighting);
    let (vb2, idx2) = make_quad_pos_norm_uv(0.0);
    let mat_lit = SimpleMaterialDef::create_with_image(
        "white_pal5_lit",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_program(&PAL5_NORMAL_LIT_PROGRAM)
    .with_blend(BlendMode::Opaque)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None)
    .with_params(MaterialParams::default());
    attach_quad(&renderer, &scene_lit, "pal5_lit", vb2, idx2, &mat_lit);
    let px_lit = center_pixel(
        &renderer.render_scene_rgba(&scene_lit, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert!(
        px_lit[0] > px_lit[1].saturating_add(50),
        "PAL5_NORMAL_LIT_PROGRAM should render red-ambient lit quad, got {px_lit:?}"
    );
}

#[cfg(feature = "pal5-runtime")]
#[test]
#[ignore]
fn gpu_pal5_skin_bump_tests_shader_alpha_and_preserves_diffuse_rgb() {
    use radiance::scene::DirectionalLight;
    use shared::programs::{
        PAL5_SKIN_NORMAL_LIT_A_PROGRAM, PAL5_SKIN_NORMAL_LIT_B_PROGRAM,
        PAL5_SKIN_NORMAL_LIT_PROGRAM,
    };

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let diffuse = TextureStore::get_or_update_straight("test::pal5_bump_diffuse", || {
        Some(solid_rgba(200, 80, 40, 153))
    });
    let normal = TextureStore::get_or_update_straight("test::pal5_bump_normal", || {
        Some(solid_rgba(128, 128, 255, 255))
    });
    let black = TextureStore::get_or_update_straight("test::pal5_bump_black", || {
        Some(solid_rgba(0, 0, 0, 153))
    });
    let mut render = |program: &'static radiance::rendering::ProgramDesc, highlight: bool| {
        let scene = CoreScene::create();
        setup_camera(&scene);
        let lighting = if highlight {
            SceneLighting::with_sun(
                [0.0; 3],
                vec![],
                DirectionalLight::new(Vec3::new(0.0, 0.0, 1.0), [1.0; 3]),
            )
        } else {
            SceneLighting {
                ambient: [1.0; 3],
                ..Default::default()
            }
        };
        scene.set_lighting(lighting);

        let mut vb = VertexBuffer::new(program.vertex_components, 4);
        for (i, pos) in [
            [-20.0, -20.0, 0.0],
            [20.0, -20.0, 0.0],
            [20.0, 20.0, 0.0],
            [-20.0, 20.0, 0.0],
        ]
        .into_iter()
        .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| *p = pos);
            vb.set_component(i, VertexComponents::NORMAL, |n: &mut [f32; 3]| {
                *n = [0.0, 0.0, 1.0]
            });
            vb.set_component(i, VertexComponents::TANGENT, |t: &mut [f32; 3]| {
                *t = [1.0, 0.0, 0.0]
            });
        }
        let material = MaterialDef::builder(program)
            .textures(vec![
                if highlight {
                    black.clone()
                } else {
                    diffuse.clone()
                },
                normal.clone(),
            ])
            .blend(BlendMode::AlphaBlend)
            .depth(DepthMode::Disabled)
            .cull(CullMode::None)
            .params(MaterialParams {
                alpha_ref: 199.5 / 255.0,
                ambient: [1.0; 4],
                ..Default::default()
            })
            .build();
        attach_quad(
            &renderer,
            &scene,
            "skin_bump",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64)
    };
    assert_eq!(render(&PAL5_SKIN_NORMAL_LIT_PROGRAM, false)[0], 0);
    let a = render(&PAL5_SKIN_NORMAL_LIT_A_PROGRAM, false);
    let b = render(&PAL5_SKIN_NORMAL_LIT_B_PROGRAM, false);
    assert!(a[0].abs_diff(200) <= 2, "A uses vertex opacity: {a:?}");
    assert!(b[0].abs_diff(170) <= 2, "B raises alpha to 0.85: {b:?}");
    let a = render(&PAL5_SKIN_NORMAL_LIT_A_PROGRAM, true);
    let b = render(&PAL5_SKIN_NORMAL_LIT_B_PROGRAM, true);
    assert!(a[0] > 30, "A retains specular at texture alpha 0.6: {a:?}");
    assert_eq!(b[0], 0, "B suppresses specular below 0.78: {b:?}");
}

#[cfg(feature = "pal5-runtime")]
#[test]
#[ignore]
fn gpu_pal5_baked_gloss_uses_map_reflection_without_changing_baked_color() {
    use radiance::scene::DirectionalLight;
    use shared::openpal5::presentation::set_gloss_specular;
    use shared::programs::PAL5_PRELIT_GLOSS_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let scene = CoreScene::create();
    setup_camera(&scene);
    let sun = DirectionalLight::new(Vec3::new(0.0, 0.0, 1.0), [0.6; 3]);
    let mut lighting = SceneLighting::with_sun([0.8; 3], vec![], sun).with_sun_shadows(false);
    let baked = [64, 96, 128, 255];
    let (vertices, indices) = make_quad_pos_diffuse_uv(0.0, baked, true);
    let material = SimpleMaterialDef::create_with_image(
        "white_pal5_gloss",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_program(&PAL5_PRELIT_GLOSS_PROGRAM)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None);
    attach_quad(&renderer, &scene, "gloss", vertices, indices, &material);

    for (reflection, expected) in [(0.0, baked), (0.5, [95, 127, 159, 255])] {
        set_gloss_specular(&mut lighting, reflection);
        scene.set_lighting(lighting.clone());
        let frame = renderer.render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0]);
        let pixel = center_pixel(&frame, 64, 64);
        for (actual, expected) in pixel.into_iter().zip(expected) {
            assert!(
                actual.abs_diff(expected) <= 2,
                "Reflection={reflection}: unexpected baked gloss pixel {pixel:?}"
            );
        }
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_world_shadow_multiplies_visible_receivers_without_writing_depth() {
    use radiance::{
        math::Mat44,
        rendering::{
            AddressMode, Pal4ShadowMaskBatch, Pal4ShadowMaskVertex, Pal4ShadowReceiverVertex,
            SamplerDef,
        },
    };

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let scene = CoreScene::create();
    setup_camera(&scene);
    scene.camera_mut().set_orthographic(2.);
    scene.camera_mut().set_clip_planes(1., 40.);
    let corners =
        |left, right, y: f32, z| [[left, -y, z], [right, -y, z], [right, y, z], [left, y, z]];
    let program = &shared::programs::PAL4_LIGHTMAP_PROGRAM;
    let mut vb = VertexBuffer::new(program.vertex_components, 4);
    for (i, position) in corners(-1., -0.5, 0.8, 1.).into_iter().enumerate() {
        vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
            *p = position
        });
        vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
            *c = u32::MAX
        });
    }
    let white = TextureStore::get_or_update_straight("pal4_shadow_occluder", || {
        Some(solid_rgba(255, 255, 255, 255))
    });
    let material = MaterialDef::builder(program)
        .textures(vec![white.clone(), white])
        .build()
        .with_blend(BlendMode::Opaque)
        .with_cull(CullMode::None);
    attach_quad(
        &renderer,
        &scene,
        "foreground",
        vb,
        vec![0, 1, 2, 0, 2, 3],
        &material,
    );

    let batches = [Pal4ShadowMaskBatch {
        vertices: Rc::from(
            corners(-0.75, 0.75, 0.75, 0.).map(|position| Pal4ShadowMaskVertex {
                position,
                uv: [0.5; 2],
            }),
        ),
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
        sampler: SamplerDef::default(),
        model: Mat44::new_identity(),
    }];
    let mut receivers = Vec::new();
    for (left, right, z, u) in [(-1., 0.5, 0., 0.5), (0., 0.5, -1., 0.5), (0.5, 1., 0., 1.5)] {
        let positions = corners(left, right, 0.8, z);
        receivers.extend([0, 1, 2, 0, 2, 3].map(|i| Pal4ShadowReceiverVertex {
            position: positions[i],
            uv: [u, 0.5],
            intensity: 128. / 255.,
        }));
    }
    let clear = [0.8, 0.6, 0.4, 0.75];
    let baseline = renderer.render_scene_rgba(&scene, clear);
    let actual = renderer
        .render_pal4_world_shadow_rgba(
            &scene,
            clear,
            &batches,
            &Mat44::new_identity(),
            &receivers,
            AddressMode::Clamp,
        )
        .unwrap();
    for (x, factor) in [
        (8, 1.0_f32),
        (24, 127. / 255.),
        (40, (127. / 255.0_f32).powi(2)),
        (56, 1.),
    ] {
        let offset = (32 * 64 + x) * 4;
        if x == 8 {
            assert_ne!(
                baseline[offset..offset + 3],
                baseline[offset + 64..offset + 67],
                "foreground fixture should cover only the left side",
            );
        }
        for channel in 0..3 {
            let expected = (f32::from(baseline[offset + channel]) * factor).round() as u8;
            assert!(
                actual[offset + channel].abs_diff(expected) <= 1,
                "x={x}, channel={channel}: {} != {expected}",
                actual[offset + channel]
            );
        }
        assert_eq!(actual[offset + 3], baseline[offset + 3]);
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_field_shadow_precedes_ordered_effect_meshes() {
    use radiance::{
        math::{BoundingSphere, Mat44},
        rendering::{
            AddressMode, Pal4ShadowMaskBatch, Pal4ShadowMaskVertex, Pal4ShadowReceiverVertex,
            Pal4WorldShadow, Pal4WorldShadowSource, SamplerDef,
        },
    };
    use shared::compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt};

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let scene = CoreScene::create();
    setup_camera(&scene);
    scene.camera_mut().set_orthographic(2.);
    scene.camera_mut().set_clip_planes(1., 40.);
    let floor = SimpleMaterialDef::create_with_image(
        "pal4_shadow_floor",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_blend(BlendMode::Opaque)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None);
    let (vertices, indices) = make_quad_pos_norm_uv(-1.);
    attach_quad(&renderer, &scene, "floor", vertices, indices, &floor);

    let core = scene.inner::<CoreScene>();
    let early =
        SimpleMaterialDef::create_with_image("pal4_shadow_early", Some(solid_rgba(0, 0, 0, 64)))
            .with_blend(BlendMode::AlphaBlend)
            .with_depth(DepthMode::Disabled)
            .with_cull(CullMode::None);
    let factory = renderer.factory();
    let atomic = CoreEntity::create("early deferred atomic".to_string(), true);
    let meshes = (0..2)
        .map(|_| {
            let (vertices, indices) = make_quad_pos_norm_uv(0.);
            factory.create_render_object(vertices, indices, &early, false)
        })
        .collect();
    atomic.set_rendering_component(Some(Rc::new(factory.create_rendering_component(meshes))));
    atomic.inner::<CoreEntity>().set_deferred_atomic(
        (0, 0),
        BoundingSphere {
            center: [0.; 3],
            radius: 1.,
        },
    );
    scene.add_entity(atomic.clone());
    core.track_deferred_frame(&atomic);

    let material = SimpleMaterialDef::create_with_image(
        "pal4_shadow_effect",
        Some(solid_rgba(255, 0, 0, 128)),
    )
    .with_blend(BlendMode::AlphaBlend)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None);
    let (vertices, indices) = make_quad_pos_norm_uv(0.);
    let effect = attach_quad(&renderer, &scene, "effect", vertices, indices, &material);
    let rendering = effect.get_rendering_component().unwrap();
    rendering.set_transparent_order(0, (2, 0));

    let corners = [
        [-0.8, -0.8, 0.],
        [0.8, -0.8, 0.],
        [0.8, 0.8, 0.],
        [-0.8, 0.8, 0.],
    ];
    let batches = Rc::from([Pal4ShadowMaskBatch {
        vertices: Rc::from(corners.map(|position| Pal4ShadowMaskVertex {
            position,
            uv: [0.5; 2],
        })),
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
        sampler: SamplerDef::default(),
        model: Mat44::new_identity(),
    }]);
    let collect = move |_: &CoreScene| {
        vec![Pal4WorldShadow {
            batches: Rc::clone(&batches),
            actor_to_clip: Mat44::new_identity(),
            receivers: [0, 1, 2, 0, 2, 3]
                .into_iter()
                .map(|i| Pal4ShadowReceiverVertex {
                    position: corners[i],
                    uv: [0.5; 2],
                    intensity: 128. / 255.,
                })
                .collect(),
            filter_address: AddressMode::Clamp,
            projected: None,
        }]
    };
    let clear = [0., 0., 0., 1.];
    let draw = |renderer: &mut HeadlessSceneRenderer| {
        let frame = renderer.render_scene_rgba(&scene, clear);
        let offset = (32 * 64 + 26) * 4;
        <[u8; 4]>::try_from(&frame[offset..offset + 4]).unwrap()
    };
    let unshadowed = draw(&mut renderer);
    core.set_user_data(Some(Rc::new(collect(core))));
    let combat_order = draw(&mut renderer);
    core.set_user_data::<Vec<Pal4WorldShadow>>(None);
    core.set_user_data(Some(Rc::new(
        Pal4WorldShadowSource::new(collect).before_effect_pass(2),
    )));
    let field_order = draw(&mut renderer);
    for (actual, expected) in [
        (unshadowed, [199, 71, 71]),
        (field_order, [164, 35, 35]),
        (combat_order, [99, 35, 35]),
    ] {
        assert!(
            actual[..3]
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.abs_diff(expected) <= 1),
            "expected {expected:?}, got {actual:?}",
        );
    }

    rendering.set_transparent_order(0, (1, 0));
    assert_eq!(draw(&mut renderer), combat_order);

    use radiance::rendering::{MipmapMode, StageZeroAddressing, TEXTURED_NO_LIGHT_PROGRAM};
    let edges = TextureStore::get_or_update_opaque("pal4_shadow_ribbon_edges", || {
        Some(image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba([255 * x as u8, 255 * y as u8, 16, 255])
        }))
    });
    let ribbon = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
        .textures_with_samplers(
            vec![edges],
            vec![SamplerDef {
                mipmap_mode: MipmapMode::Disabled,
                anisotropy: false,
                ..SamplerDef::DEFAULT
            }],
        )
        .blend(BlendMode::AlphaBlend)
        .depth(DepthMode::TestOnly)
        .cull(CullMode::None)
        .build()
        .with_stage_zero_addressing(StageZeroAddressing::Inherited);
    let (vertices, indices) = constant_edge_uv_quad(1.0);
    let probe = attach_quad(
        &renderer,
        &scene,
        "ribbon address witness",
        vertices,
        indices,
        &ribbon,
    );
    probe
        .get_rendering_component()
        .unwrap()
        .set_transparent_order(0, (2, 1));
    let clamped = draw(&mut renderer);
    core.set_user_data::<Pal4WorldShadowSource>(None);
    let wrapped = draw(&mut renderer);
    assert_eq!(clamped[..3], [255, 255, 16]);
    assert!(
        wrapped[..2].iter().all(|c| (120..=135).contains(c)),
        "{wrapped:?}"
    );
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_single_level_texture_is_not_averaged_by_generated_mips() {
    use radiance::rendering::{MipmapMode, ResolvedTexture, SamplerDef};
    use shared::programs::PAL4_LIGHTMAP_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("headless Vulkan");
    let baked = TextureStore::get_or_update("gpu_pal4_mip_white", || {
        Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
    });
    for (base_only, mipmap_mode) in [
        (false, MipmapMode::Linear),
        (true, MipmapMode::Linear),
        (false, MipmapMode::Disabled),
    ] {
        let name = format!("gpu_pal4_mip_stripes_{base_only}");
        let diffuse = TextureStore::get_or_try_resolve(&name, true, || {
            let image = image::RgbaImage::from_fn(256, 4, |x, _| {
                let gray = if x % 4 < 2 { 255 } else { 0 };
                image::Rgba([gray, gray, gray, 255])
            });
            let name = name.clone();
            Ok::<_, ()>(if base_only {
                ResolvedTexture::BaseLevel { name, image }
            } else {
                ResolvedTexture::Asset {
                    name,
                    image,
                    cacheable: true,
                }
            })
        })
        .unwrap();
        let scene = CoreScene::create();
        setup_camera(&scene);
        let mut vb = VertexBuffer::new(PAL4_LIGHTMAP_PROGRAM.vertex_components, 4);
        for (i, (x, y)) in [(-20.0, -20.0), (20.0, -20.0), (20.0, 20.0), (-20.0, 20.0)]
            .into_iter()
            .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = [x, y, 0.0]
            });
            vb.set_component(i, VertexComponents::TEXCOORD, |t: &mut [f32; 2]| {
                *t = [0.1 + (x + 20.0) * 0.4, 0.5]
            });
            vb.set_component(i, VertexComponents::TEXCOORD2, |t: &mut [f32; 2]| {
                *t = [0.5; 2]
            });
            vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = u32::MAX
            });
        }
        let material = MaterialDef::builder(&PAL4_LIGHTMAP_PROGRAM)
            .textures_with_samplers(
                vec![baked.clone(), diffuse],
                vec![
                    SamplerDef {
                        mipmap_mode,
                        anisotropy: false,
                        ..Default::default()
                    };
                    2
                ],
            )
            .params(MaterialParams {
                intensity: 0.0,
                ..Default::default()
            })
            .build()
            .with_cull(CullMode::None);
        attach_quad(
            &renderer,
            &scene,
            "minified",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        let pixels = renderer.render_scene_rgba(&scene, [1.0, 0.0, 1.0, 1.0]);
        let samples: Vec<_> = (8..56).map(|x| pixels[(32 * 64 + x) * 4]).collect();
        let min = *samples.iter().min().unwrap();
        let max = *samples.iter().max().unwrap();
        if base_only || mipmap_mode == MipmapMode::Disabled {
            assert!(min < 20 && max > 235, "base level range: {min}..{max}");
        } else {
            assert!(
                min >= 126 && max <= 129,
                "generated mip range: {min}..{max}"
            );
        }
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_lightmap_modulates_both_uv_sets_and_vertex_color_without_floor() {
    use radiance::scene::{Fog, FogFalloff};
    use shared::programs::PAL4_LIGHTMAP_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let strip = |left, right| {
        image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba(if x == 0 { left } else { right }))
    };
    let baked = TextureStore::get_or_update_straight("gpu_pal4_baked_strip", || {
        Some(strip([0, 0, 0, 255], [128, 128, 128, 255]))
    });
    let diffuse = TextureStore::get_or_update_straight("gpu_pal4_diffuse_strip", || {
        Some(strip([200, 200, 200, 255], [0, 0, 0, 255]))
    });
    for (lightmap_u, brightness, fog, expected) in [
        (0.25, 0.75, None, [0, 0, 0]),
        (0.75, 0.0, None, [100, 50, 25]),
        (0.75, 0.5, None, [151, 75, 38]),
        (
            0.25,
            0.75,
            Some(FogFalloff::Linear {
                start: 10.0,
                end: 30.0,
            }),
            [0, 0, 128],
        ),
        (
            0.25,
            0.75,
            Some(FogFalloff::Exponential { density: 0.025 }),
            [0, 0, 100],
        ),
        (
            0.25,
            0.75,
            Some(FogFalloff::ExponentialSquared { density: 0.025 }),
            [0, 0, 56],
        ),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        if let Some(falloff) = fog {
            let core = scene.inner::<CoreScene>();
            let mut lighting = core.lighting().clone();
            lighting.fog = Some(Fog {
                color: [0.0, 0.0, 1.0],
                falloff,
            });
            core.set_lighting(lighting);
        }
        let mut vb = VertexBuffer::new(PAL4_LIGHTMAP_PROGRAM.vertex_components, 4);
        for (i, pos) in [
            [-20.0, -20.0, 0.0],
            [20.0, -20.0, 0.0],
            [20.0, 20.0, 0.0],
            [-20.0, 20.0, 0.0],
        ]
        .into_iter()
        .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| *p = pos);
            vb.set_component(i, VertexComponents::TEXCOORD, |t: &mut [f32; 2]| {
                *t = [0.25, 0.5]
            });
            vb.set_component(i, VertexComponents::TEXCOORD2, |t: &mut [f32; 2]| {
                *t = [lightmap_u, 0.5]
            });
            vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = 0xff_ff_80_80
            });
        }
        let material = MaterialDef::builder(&PAL4_LIGHTMAP_PROGRAM)
            .textures(vec![baked.clone(), diffuse.clone()])
            .params(MaterialParams {
                tint: [1.0, 1.0, 0.5, 1.0],
                intensity: brightness,
                ..Default::default()
            })
            .build()
            .with_blend(BlendMode::Opaque)
            .with_cull(CullMode::None);
        attach_quad(
            &renderer,
            &scene,
            "lightmap",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        let pixel = center_pixel(
            &renderer.render_scene_rgba(&scene, [1.0, 0.0, 1.0, 1.0]),
            64,
            64,
        );
        assert!(
            pixel
                .into_iter()
                .zip(expected)
                .all(|(actual, want)| actual.abs_diff(want) <= 1),
            "expected {expected:?}, got {pixel:?} at UV {lightmap_u}, brightness {brightness}, fog {fog:?}"
        );
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_lightmap_cutout_preserves_positive_alpha_and_discards_zero() {
    use shared::programs::PAL4_LIGHTMAP_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("headless Vulkan");
    let diffuse = TextureStore::get_or_update("gpu_pal4_alpha_white", || {
        Some(solid_rgba(255, 255, 255, 255))
    });
    for (alpha, blend, alpha_ref, visible) in [
        (0, BlendMode::AlphaTest, 0.0, false),
        (1, BlendMode::AlphaTest, 0.0, true),
        (127, BlendMode::AlphaTest, 0.0, true),
        (127, BlendMode::AlphaTest, 0.5, false),
        (128, BlendMode::AlphaTest, 0.5, true),
        (0, BlendMode::Opaque, 0.0, true),
    ] {
        let baked =
            TextureStore::get_or_update_straight(&format!("gpu_pal4_alpha_{alpha}"), || {
                Some(solid_rgba(0, 255, 0, alpha))
            });
        let scene = CoreScene::create();
        setup_camera(&scene);
        let mut vb = VertexBuffer::new(PAL4_LIGHTMAP_PROGRAM.vertex_components, 4);
        for (i, (x, y)) in [(-20., -20.), (20., -20.), (20., 20.), (-20., 20.)]
            .into_iter()
            .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = [x, y, 0.]
            });
            for uv in [VertexComponents::TEXCOORD, VertexComponents::TEXCOORD2] {
                vb.set_component(i, uv, |t: &mut [f32; 2]| *t = [0.5; 2]);
            }
            vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = u32::MAX
            });
        }
        let material = MaterialDef::builder(&PAL4_LIGHTMAP_PROGRAM)
            .textures(vec![baked, diffuse.clone()])
            .blend(blend)
            .params(MaterialParams {
                alpha_ref,
                intensity: 0.0,
                ..Default::default()
            })
            .cull(CullMode::None)
            .build();
        attach_quad(
            &renderer,
            &scene,
            "cutout",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        let pixel = center_pixel(
            &renderer.render_scene_rgba(&scene, [0., 0., 0., 1.]),
            64,
            64,
        );
        assert_eq!(
            pixel[1] > 0,
            visible,
            "{alpha}, {blend:?}, {alpha_ref}: {pixel:?}"
        );
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_ordinary_lighting_applies_ambient_and_prelight_before_texture() {
    use shared::programs::{PAL4_ACTOR_LIT_PROGRAM, PAL4_PROP_PRELIT_PROGRAM};

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let texture = TextureStore::get_or_update_straight("gpu_pal4_prop_prelight", || {
        Some(solid_rgba(200, 160, 120, 255))
    });
    for (program, mode, ambient, coefficient, tint, expected) in [
        (
            &PAL4_PROP_PRELIT_PROGRAM,
            0.0,
            [1.0; 3],
            1.0,
            [1.0; 4],
            [200, 160, 120, 255],
        ),
        (
            &PAL4_PROP_PRELIT_PROGRAM,
            0.0,
            [0.75, 0.5, 0.25],
            0.5,
            [0.5, 1.0, 1.0, 1.0],
            [118, 120, 15, 255],
        ),
        (
            &PAL4_ACTOR_LIT_PROGRAM,
            1.0,
            [0.75, 0.5, 0.25],
            0.5,
            [0.5, 1.0, 1.0, 0.5],
            [38, 40, 15, 128],
        ),
        (
            &PAL4_ACTOR_LIT_PROGRAM,
            2.0,
            [0.75, 0.5, 0.25],
            0.5,
            [0.5, 1.0, 1.0, 0.5],
            [118, 120, 15, 64],
        ),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene.set_lighting(SceneLighting::new(ambient, vec![]));
        let mut vb = VertexBuffer::new(program.vertex_components, 4);
        for (i, position) in [
            [-20.0, -20.0, 0.0],
            [20.0, -20.0, 0.0],
            [20.0, 20.0, 0.0],
            [-20.0, 20.0, 0.0],
        ]
        .into_iter()
        .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = position
            });
            vb.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = 0x80_cc_80_00
            });
        }
        let material = MaterialDef::builder(program)
            .textures(vec![texture.clone()])
            .params(MaterialParams {
                tint,
                ambient: [coefficient, mode, 0.0, 0.0],
                ..Default::default()
            })
            .cull(CullMode::None)
            .build()
            .with_blend(BlendMode::Opaque);
        attach_quad(
            &renderer,
            &scene,
            "field prop",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64);
        assert!(
            pixel
                .into_iter()
                .zip(expected)
                .all(|(actual, want)| actual.abs_diff(want) <= 1),
            "expected {expected:?}, got {pixel:?} at ambient {ambient:?}, mode {mode}"
        );
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_generic_clip_tints_prelight_before_clamp_and_multiplies_texture_alpha() {
    use shared::programs::PAL4_PROP_PRELIT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let scene = CoreScene::create();
    setup_camera(&scene);
    scene.set_camera_distance_opt_enabled(true);
    scene.set_lighting(SceneLighting::new([1.; 3], vec![]));
    let texture = TextureStore::get_or_update_straight("gpu_pal4_clipped_prelit", || {
        Some(solid_rgba(200, 160, 120, 128))
    });
    let material = MaterialDef::builder(&PAL4_PROP_PRELIT_PROGRAM)
        .textures(vec![texture])
        .params(MaterialParams {
            ambient: [1., 0., 0., 0.],
            shared_clip_depth_write: true,
            ..Default::default()
        })
        .cull(CullMode::None)
        .build()
        .with_blend(BlendMode::AlphaBlend);
    let (vertices, indices) = make_quad_pos_diffuse_uv(0., [255, 128, 0, 255], false);
    let entity = attach_quad(
        &renderer,
        &scene,
        "clipped field prop",
        vertices,
        indices,
        &material,
    );
    let rendering = entity.get_rendering_component().unwrap();
    let draw = rendering.render_objects()[0].as_dyn();
    for (cutoff, expected) in [
        (80., [100, 80, 60, 64]),
        (45., [50, 30, 15, 16]),
        (19., [0; 4]),
        (80., [100, 80, 60, 64]),
    ] {
        assert!(draw.set_camera_clip_shared_color(Some(field_camera_clip(cutoff))));
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
        assert!(
            pixel
                .into_iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "{cutoff}: expected {expected:?}, got {pixel:?}"
        );
    }
    add_pal4_clip_depth_control(&renderer, &scene, "gpu_pal4_prelit_depth_background");
    for (cutoff, expected) in [
        (Some(80.), [100, 80, 60]),
        (Some(45.), [50, 30, 15]),
        (Some(20.), [0, 255, 0]),
        (None, [0, 255, 0]),
    ] {
        assert!(draw.set_camera_clip_shared_color(cutoff.map(field_camera_clip)));
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
        assert!(
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "{cutoff:?} with a later draw: expected {expected:?}, got {pixel:?}"
        );
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_environment_projects_camera_normals_and_keeps_alpha_pass_adjacent() {
    use radiance::{
        rendering::{FilterMode, MipmapMode, SamplerDef},
        scene::{Fog, FogFalloff},
    };
    use shared::programs::PAL4_ENVIRONMENT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let opaque = TextureStore::get_or_update_straight("gpu_pal4_env_opaque", || {
        Some(solid_rgba(80, 120, 160, 255))
    });
    let transparent = TextureStore::get_or_update_straight("gpu_pal4_env_transparent", || {
        Some(solid_rgba(0, 255, 0, 0))
    });
    let reflection = TextureStore::get_or_update_raw("gpu_pal4_env_quadrants", || {
        Some(image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba(match (x, y) {
                (0, 0) => [255, 0, 0, 255],
                (1, 0) => [0, 255, 0, 255],
                _ => [0, 0, 255, 255],
            })
        }))
    });
    let sampler = SamplerDef {
        min_filter: FilterMode::Nearest,
        mag_filter: FilterMode::Nearest,
        mipmap_mode: MipmapMode::Disabled,
        anisotropy: false,
        ..SamplerDef::DEFAULT
    };
    for (base_blend, rotated, foreground, fog, expected) in [
        (BlendMode::Opaque, false, None, false, [40, 111, 80]),
        (BlendMode::Opaque, true, None, false, [91, 60, 80]),
        (BlendMode::AlphaTest, true, None, false, [91, 60, 80]),
        (BlendMode::AlphaBlend, true, None, true, [26, 0, 0]),
        (
            BlendMode::AlphaBlend,
            true,
            Some(BlendMode::AlphaBlend),
            false,
            [25, 0, 100],
        ),
        (
            BlendMode::AlphaBlend,
            true,
            Some(BlendMode::Opaque),
            false,
            [0, 0, 200],
        ),
    ] {
        let mode = f32::from(base_blend == BlendMode::Opaque);
        let scene = CoreScene::create();
        setup_camera(&scene);
        if rotated {
            scene
                .camera_mut()
                .transform_mut()
                .set_position(&Vec3::new(12.0, 0.0, 16.0))
                .look_at(&Vec3::new(0.0, 0.0, 0.0));
        }
        let mut lighting = SceneLighting::new([1.0; 3], vec![]);
        if fog {
            lighting.fog = Some(Fog {
                color: [0.0, 1.0, 0.0],
                falloff: FogFalloff::Linear {
                    start: 10.0,
                    end: 30.0,
                },
            });
        }
        scene.set_lighting(lighting);
        let (mut vertices, indices) = make_quad_pos_diffuse_uv(0.0, [255; 4], true);
        for i in 0..4 {
            vertices.set_component(i, VertexComponents::NORMAL, |normal: &mut [f32; 3]| {
                *normal = [0.2, 0.6, 0.7745967];
            });
        }
        let params = MaterialParams {
            ambient: [0.5, mode, 51.0 / 255.0, 0.0],
            ..Default::default()
        };
        let base = MaterialDef::builder(&PAL4_ENVIRONMENT_PROGRAM)
            .textures_with_samplers(
                vec![
                    if base_blend == BlendMode::AlphaBlend {
                        transparent.clone()
                    } else {
                        opaque.clone()
                    },
                    reflection.clone(),
                ],
                vec![sampler; 2],
            )
            .params(params)
            .cull(CullMode::None)
            .blend(base_blend)
            .build();
        let base = if mode == 0.0 {
            let mut overlay_params = params;
            overlay_params.ambient[1] = 2.0;
            let overlay = base
                .clone()
                .with_blend(BlendMode::Additive)
                .with_depth(DepthMode::TestOnlyLessEqual)
                .with_params(overlay_params);
            base.with_follow_up(overlay)
        } else {
            base
        };
        attach_quad(
            &renderer,
            &scene,
            "environment base",
            vertices,
            indices,
            &base,
        );

        if let Some(blend) = foreground {
            let rgba = [
                0,
                0,
                200,
                if blend == BlendMode::Opaque { 255 } else { 128 },
            ];
            let material = MaterialDef::builder(&shared::programs::PAL4_EFFECT_PROGRAM)
                .textures(vec![TextureStore::get_or_update_straight(
                    &format!("gpu_pal4_env_cover_{blend:?}"),
                    || Some(solid_rgba(rgba[0], rgba[1], rgba[2], rgba[3])),
                )])
                .cull(CullMode::None)
                .blend(blend)
                .build();
            let z = if blend == BlendMode::Opaque { 1.0 } else { 0.0 };
            let (vertices, indices) = make_quad_pos_diffuse_uv(z, [255; 4], false);
            attach_quad(
                &renderer,
                &scene,
                "later base",
                vertices,
                indices,
                &material,
            );
        }
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64);
        assert!(
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "base {base_blend:?}, rotated {rotated}, foreground {foreground:?}, fog {fog}: {pixel:?} != {expected:?}"
        );
    }
}

#[cfg(feature = "pal4")]
fn field_camera_clip(distance: f32) -> radiance::rendering::SharedColorCameraClip {
    radiance::rendering::SharedColorCameraClip {
        center: [0.; 3],
        distance,
        policy: shared::openpal4::FIELD_CLIP_POLICY,
    }
}

#[cfg(feature = "pal4")]
fn add_pal4_clip_depth_control(
    renderer: &HeadlessSceneRenderer,
    scene: &ComRc<IScene>,
    texture_name: &str,
) {
    use radiance::rendering::{
        DepthPolicy, DrawListKind, FramePass, FramePlan, LoadOp, RenderTargetId,
        TEXTURED_NO_LIGHT_PROGRAM,
    };
    struct InsertionOrder;
    impl ScenePreparer for InsertionOrder {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut draws: Vec<_> = (0..ctx.candidates.len()).collect();
            draws.sort_by_key(|&index| ctx.candidates[index].entity_index);
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "clipped_prop_depth",
                target: RenderTargetId::PrimaryColor,
                reads: Vec::new(),
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..draws.len(),
            });
            PreparedView {
                custom_draws: Some(
                    draws
                        .into_iter()
                        .map(|candidate_index| PreparedDraw { candidate_index })
                        .collect(),
                ),
                secondary_views: Vec::new(),
                plan,
            }
        }
    }

    scene
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(InsertionOrder));
    let background = TextureStore::get_or_update_straight(texture_name, || {
        Some(solid_rgba(0, 255, 0, 255))
    });
    let background = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
        .textures(vec![background])
        .cull(CullMode::None)
        .build();
    let (vertices, indices) = constant_edge_uv_quad(-1.);
    attach_quad(
        renderer,
        scene,
        "later, farther prop",
        vertices,
        indices,
        &background,
    );
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_generic_clip_ordinary_textured_props_write_only_covered_depth() {
    use shared::programs::PAL4_PROP_AMBIENT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    for (
        blend,
        alpha,
        ambient,
        coefficient,
        foreground_name,
        background_name,
        near_rgb,
        ramp_rgb,
    ) in [
        (
            BlendMode::Opaque,
            255,
            [1.; 3],
            1.,
            "gpu_pal4_ordinary_unit",
            "gpu_pal4_ordinary_unit_back",
            [200, 160, 120],
            [50, 40, 30],
        ),
        (
            BlendMode::Opaque,
            255,
            [1., 0.5, 0.25],
            0.75,
            "gpu_pal4_ordinary_opaque",
            "gpu_pal4_ordinary_opaque_back",
            [150, 60, 23],
            [38, 15, 6],
        ),
        (
            BlendMode::AlphaTest,
            128,
            [1., 0.5, 0.25],
            0.75,
            "gpu_pal4_ordinary_alpha",
            "gpu_pal4_ordinary_alpha_back",
            [75, 30, 11],
            [19, 8, 3],
        ),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        scene.set_camera_distance_opt_enabled(true);
        scene.set_lighting(SceneLighting::new(ambient, vec![]));
        let texture = TextureStore::get_or_update(foreground_name, || {
            Some(solid_rgba(200, 160, 120, alpha))
        });
        let material = MaterialDef::builder(&PAL4_PROP_AMBIENT_PROGRAM)
            .textures(vec![texture])
            .params(MaterialParams {
                ambient: [coefficient, 0., 0., 0.],
                tint: [0.8, 0.5, 0.25, 1.],
                shared_clip_depth_write: true,
                ..Default::default()
            })
            .cull(CullMode::None)
            .build()
            .with_blend(blend);
        let (vertices, indices) = constant_edge_uv_quad(0.);
        let entity = attach_quad(
            &renderer,
            &scene,
            "ordinary field prop",
            vertices,
            indices,
            &material,
        );
        if blend == BlendMode::AlphaTest {
            let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
            assert!(
                pixel
                    .iter()
                    .zip([60, 15, 3, 128])
                    .all(|(got, want)| got.abs_diff(want) <= 1),
                "expected ambient-modulated authored tint and unchanged coverage, got {pixel:?}"
            );
        }
        add_pal4_clip_depth_control(&renderer, &scene, background_name);
        let rendering = entity.get_rendering_component().unwrap();
        let draw = rendering.render_objects()[0].as_dyn();
        for (cutoff, expected) in [
            (80., near_rgb),
            (45., ramp_rgb),
            (20., [0, 255, 0]),
            (19., [0, 255, 0]),
        ] {
            assert!(draw.set_camera_clip_shared_color(Some(field_camera_clip(cutoff))));
            let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
            assert!(
                pixel[..3]
                    .iter()
                    .zip(expected)
                    .all(|(got, want)| got.abs_diff(want) <= 1),
                "{blend:?} at {cutoff}: expected {expected:?}, got {pixel:?}"
            );
        }
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_generic_clip_switches_opaque_environment_to_an_independent_overlay() {
    use shared::programs::PAL4_ENVIRONMENT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let scene = CoreScene::create();
    setup_camera(&scene);
    scene.set_camera_distance_opt_enabled(true);
    scene.set_lighting(SceneLighting::new([1.; 3], vec![]));
    let base = TextureStore::get_or_update_straight("gpu_pal4_fade_env_base", || {
        Some(solid_rgba(80, 120, 160, 255))
    });
    let reflection = TextureStore::get_or_update_straight("gpu_pal4_fade_env_map", || {
        Some(solid_rgba(255, 0, 0, 255))
    });
    let params = MaterialParams {
        ambient: [1., 1., 26. / 255., 0.],
        alpha_ref: 0.,
        ..Default::default()
    };
    let material = MaterialDef::builder(&PAL4_ENVIRONMENT_PROGRAM)
        .textures(vec![base, reflection])
        .params(params)
        .cull(CullMode::None)
        .build();
    let overlay = material
        .clone()
        .with_blend(BlendMode::Additive)
        .with_depth(DepthMode::TestOnlyLessEqual)
        .with_params(MaterialParams {
            ambient: [1., 2., 26. / 255., 0.],
            ..params
        });
    let material = material
        .with_depth(DepthMode::TestWriteLessEqual)
        .with_params(MaterialParams {
            shared_clip_depth_write: true,
            ..params
        })
        .with_translucent_follow_up(overlay);
    let (vertices, indices) = make_quad_pos_diffuse_uv(0., [255; 4], true);
    let entity = attach_quad(
        &renderer,
        &scene,
        "clipped environment prop",
        vertices,
        indices,
        &material,
    );
    let rendering = entity.get_rendering_component().unwrap();
    let draw = rendering.render_objects()[0].as_dyn();
    for (cutoff, expected) in [
        (80., [106, 120, 160]),
        (45., [46, 30, 40]),
        (20., [26, 0, 0]),
        (19., [0; 3]),
        (80., [106, 120, 160]),
    ] {
        assert!(draw.set_camera_clip_shared_color(Some(field_camera_clip(cutoff))));
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
        assert!(
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "{cutoff}: expected {expected:?}, got {pixel:?}"
        );
    }

    add_pal4_clip_depth_control(&renderer, &scene, "gpu_pal4_env_depth_background");
    for (cutoff, expected) in [(45., [46, 30, 40]), (20., [0, 255, 0]), (19., [0, 255, 0])] {
        assert!(draw.set_camera_clip_shared_color(Some(field_camera_clip(cutoff))));
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
        assert!(
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "{cutoff} with a later draw: expected {expected:?}, got {pixel:?}"
        );
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_bump_reflection_samples_authored_mips_and_combines_in_retail_order() {
    use radiance::rendering::{FilterMode, MipmapMode, SamplerDef};
    use shared::programs::PAL4_BUMP_REFLECTION_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
    let base = TextureStore::get_or_update_straight("gpu_pal4_bump_base", || {
        Some(solid_rgba(64, 128, 64, 255))
    });
    let normal = TextureStore::get_or_create_raw_mip_chain("gpu_pal4_bump_normal", || {
        Ok(vec![
            solid_rgba(0, 0, 128, 255),
            image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 128, 255])),
            image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 128, 255])),
        ])
    })
    .unwrap();
    let reflection = TextureStore::get_or_update_raw("gpu_pal4_bump_reflection", || {
        Some(image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba(match (x, y) {
                (0, 0) => [0, 255, 0, 0],
                (1, 1) => [255, 0, 0, 0],
                _ => [0, 0, 255, 0],
            })
        }))
    });
    let reflection_sampler = SamplerDef {
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        mipmap_mode: MipmapMode::Disabled,
        anisotropy: false,
        ..SamplerDef::UI
    };
    for (uv_range, modulate, expected) in [
        (1.0, 0.0, [13, 153, 13, 255]),
        (1.0, 1.0, [13, 90, 13, 255]),
        (1024.0, 0.0, [192, 128, 64, 255]),
        (1024.0, 1.0, [96, 128, 64, 255]),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        let mut vb = VertexBuffer::new(PAL4_BUMP_REFLECTION_PROGRAM.vertex_components, 4);
        for (i, (position, uv)) in [
            ([-20.0, -20.0, 0.0], [0.0, uv_range]),
            ([20.0, -20.0, 0.0], [uv_range, uv_range]),
            ([20.0, 20.0, 0.0], [uv_range, 0.0]),
            ([-20.0, 20.0, 0.0], [0.0, 0.0]),
        ]
        .into_iter()
        .enumerate()
        {
            vb.set_component(i, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = position
            });
            vb.set_component(i, VertexComponents::NORMAL, |n: &mut [f32; 3]| {
                *n = [0.0, 0.0, 1.0]
            });
            vb.set_component(i, VertexComponents::TANGENT, |t: &mut [f32; 3]| {
                *t = [1.0, 0.0, 0.0]
            });
            vb.set_component(i, VertexComponents::TEXCOORD, |t: &mut [f32; 2]| *t = uv);
        }
        let material = MaterialDef::builder(&PAL4_BUMP_REFLECTION_PROGRAM)
            .textures_with_samplers(
                vec![base.clone(), normal.clone(), reflection.clone()],
                vec![
                    SamplerDef::DEFAULT,
                    SamplerDef {
                        mipmap_mode: MipmapMode::Nearest,
                        anisotropy: false,
                        ..SamplerDef::DEFAULT
                    },
                    reflection_sampler,
                ],
            )
            .params(MaterialParams {
                ambient: [0.2, 1.5, 0.5, modulate],
                shared_clip_depth_write: true,
                ..Default::default()
            })
            .build()
            .with_cull(CullMode::None);
        let entity = attach_quad(
            &renderer,
            &scene,
            "bump",
            vb,
            vec![0, 1, 2, 0, 2, 3],
            &material,
        );
        let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64);
        assert!(
            pixel
                .into_iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= 1),
            "UV range {uv_range}, modulation {modulate}: expected {expected:?}, got {pixel:?}"
        );
        let component = entity.get_rendering_component().unwrap();
        let object = component.render_objects()[0].as_dyn();
        assert!(object.set_color_override(Some([255, 255, 255, 128])));
        let faded = center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64);
        assert!(
            faded[..3]
                .iter()
                .zip(expected)
                .all(|(&got, want)| got.abs_diff(want.div_ceil(2)) <= 1),
            "expected half opacity without changing reflectance: {pixel:?} -> {faded:?}"
        );
        assert!(object.set_color_override(Some([255; 4])));
        assert_eq!(
            center_pixel(&renderer.render_scene_rgba(&scene, [0.0; 4]), 64, 64),
            pixel
        );
        if uv_range == 1.0 && modulate == 1.0 {
            scene.set_camera_distance_opt_enabled(true);
            assert!(object.set_camera_clip_shared_color(Some(field_camera_clip(45.))));
            let ramp = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
            assert!(ramp[0] > 0 && ramp[0] < faded[0], "{ramp:?} vs {faded:?}");

            add_pal4_clip_depth_control(&renderer, &scene, "gpu_pal4_bump_clip_back");
            assert_eq!(
                center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64),
                ramp
            );
            for cutoff in [20., 19.] {
                assert!(object.set_camera_clip_shared_color(Some(field_camera_clip(cutoff))));
                let pixel = center_pixel(&renderer.render_scene_rgba(&scene, [0.; 4]), 64, 64);
                assert_eq!(pixel, [0, 255, 0, 255], "cutoff {cutoff}");
            }
        }
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_shadow_receiver_multiplies_existing_color_without_writing_depth() {
    use radiance::rendering::{MipmapMode, SamplerDef};
    use shared::programs::PAL4_EFFECT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");
    let surface = SimpleMaterialDef::create_with_image(
        "gpu_pal4_shadow_receiver_white",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_program(&PAL4_EFFECT_PROGRAM)
    .with_blend(BlendMode::Opaque)
    .with_cull(CullMode::None);
    let mask_texture = TextureStore::get_or_update_raw("gpu_pal4_projected_mask", || {
        Some(image::RgbaImage::from_fn(2, 1, |x, _| {
            image::Rgba(if x == 0 {
                [0, 0, 102, 0]
            } else {
                [0, 102, 204, 50]
            })
        }))
    });
    let mask = MaterialDef::builder(&PAL4_EFFECT_PROGRAM)
        .textures_with_samplers(
            vec![mask_texture],
            vec![SamplerDef {
                mipmap_mode: MipmapMode::Disabled,
                anisotropy: false,
                ..SamplerDef::UI
            }],
        )
        .build()
        .with_cull(CullMode::None)
        .with_blend(BlendMode::MultiplyInverseSourceColor);

    let background = [175, 150, 125, 160];
    for (receiver, mask_z, count, expected) in [
        (true, 1.0, 1, [175, 120, 50, 160]),
        (true, -1.0, 1, background),
        (false, 0.0, 2, [175, 96, 20, 160]),
    ] {
        let scene = CoreScene::create();
        setup_camera(&scene);
        if receiver {
            let (vb, idx) = make_quad_pos_diffuse_uv(0.0, background, false);
            attach_quad(&renderer, &scene, "receiver", vb, idx, &surface);
        }
        // The last case draws two masks at exactly the same depth. A depth
        // write on the first mask would make the second fail its strict test.
        for _ in 0..count {
            let (mut vb, idx) = make_quad_pos_diffuse_uv(mask_z, [255; 4], false);
            for i in 0..vb.count() {
                vb.set_component(i, VertexComponents::TEXCOORD, |uv: &mut [f32; 2]| {
                    *uv = [0.5, 0.5];
                });
            }
            attach_quad(&renderer, &scene, "projected mask", vb, idx, &mask);
        }
        let pixel = center_pixel(
            &renderer
                .render_scene_rgba(&scene, background.map(|channel| f32::from(channel) / 255.0)),
            64,
            64,
        );
        assert_eq!(pixel, expected, "receiver={receiver}, mask depth={mask_z}");
    }
}

#[cfg(feature = "pal4")]
#[test]
#[ignore]
fn gpu_pal4_effect_and_multi_game_isolation_on_shared_renderer() {
    use shared::programs::PAL4_EFFECT_PROGRAM;

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    // 1. Render PAL4_EFFECT_PROGRAM
    let scene_pal4 = CoreScene::create();
    setup_camera(&scene_pal4);
    let (vb, idx) = make_quad_pos_diffuse_uv(0.0, [25, 50, 240, 255], false);
    let mat_eff = SimpleMaterialDef::create_with_image(
        "white_pal4_eff",
        Some(solid_rgba(255, 255, 255, 255)),
    )
    .with_program(&PAL4_EFFECT_PROGRAM)
    .with_blend(BlendMode::Opaque)
    .with_depth(DepthMode::Disabled)
    .with_cull(CullMode::None);
    attach_quad(&renderer, &scene_pal4, "pal4_effect", vb, idx, &mat_eff);
    let px_pal4 = center_pixel(
        &renderer.render_scene_rgba(&scene_pal4, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_eq!(&px_pal4[..3], &[25, 50, 240]);

    let scene_diffuse = CoreScene::create();
    setup_camera(&scene_diffuse);
    let (vb, idx) = make_quad_pos_diffuse_uv(0.0, [25, 50, 240, 255], false);
    let diffuse = TextureStore::get_or_update_straight("gpu_pal4_fallback_diffuse", || {
        Some(solid_rgba(102, 153, 51, 255))
    });
    let material = MaterialDef::builder(&PAL4_EFFECT_PROGRAM)
        .textures(vec![diffuse])
        .build()
        .with_blend(BlendMode::Opaque)
        .with_cull(CullMode::None);
    attach_quad(
        &renderer,
        &scene_diffuse,
        "pal4_diffuse",
        vb,
        idx,
        &material,
    );
    let pixel = center_pixel(
        &renderer.render_scene_rgba(&scene_diffuse, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_eq!(&pixel[..3], &[10, 30, 48]);

    // 2. Immediately render a plain default scene on the same renderer to verify zero state leak
    let scene_plain = CoreScene::create();
    setup_camera(&scene_plain);
    scene_plain
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(DefaultScenePreparer));
    let (vb2, idx2) = make_quad_pos_norm_uv(0.0);
    let mat_plain =
        SimpleMaterialDef::create_with_image("yellow_plain", Some(solid_rgba(240, 240, 0, 255)))
            .with_blend(BlendMode::Opaque)
            .with_depth(DepthMode::Disabled)
            .with_cull(CullMode::None);
    attach_quad(&renderer, &scene_plain, "plain", vb2, idx2, &mat_plain);
    let px_plain = center_pixel(
        &renderer.render_scene_rgba(&scene_plain, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert!(
        px_plain[0] > 200 && px_plain[1] > 200 && px_plain[2] < 30,
        "plain scene after PAL4 scene should be pure yellow with zero state leak, got {px_plain:?}"
    );
}

#[cfg(feature = "pal5-runtime")]
#[test]
#[ignore]
fn gpu_multi_view_isolation_plain_and_two_custom_previews() {
    use radiance::rendering::{
        DepthPolicy, DrawListKind, FramePass, FramePlan, LoadOp, PreparedDraw, PreparedView,
        RenderTargetId, ScenePrepareContext, ScenePreparer,
    };

    /// Custom preparer that selects a single entity by `entity_index` (not raw
    /// candidate position, which depends on opaque material sort order).
    struct SubsetPreviewPreparer {
        keep_entity_index: usize,
    }

    impl ScenePreparer for SubsetPreviewPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let chosen = ctx
                .candidates
                .iter()
                .find(|c| c.entity_index == self.keep_entity_index)
                .expect("expected candidate for keep_entity_index");
            let mut plan = FramePlan::new();
            plan.push(FramePass::DrawRange {
                label: "preview-only-one",
                target: RenderTargetId::PrimaryColor,
                reads: vec![],
                load_op: LoadOp::Clear,
                depth: DepthPolicy::Clear,
                list: DrawListKind::Main,
                range: 0..1,
            });
            PreparedView {
                plan,
                custom_draws: Some(vec![PreparedDraw {
                    candidate_index: chosen.candidate_index,
                }]),
                secondary_views: vec![],
            }
        }
    }

    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

    // Each scene has two depth-separated entities (camera is at z = +20 looking toward z = 0):
    // - Entity 0 (z = +2.0, closer): uses `PAL5_PRELIT_LIT_PROGRAM`, which reads
    //   `SceneLighting::custom_frame_params` to tint its white vertex/albedo color.
    // - Entity 1 (z = -2.0, farther): unlit solid blue quad.
    let make_two_quad_scene = |renderer: &HeadlessSceneRenderer, tag: &str| {
        let scene = CoreScene::create();
        setup_camera(&scene);

        let (vb0, idx0) = make_quad_pos_diffuse_uv(2.0, [0, 0, 0, 255], true);
        let mat0 = SimpleMaterialDef::create_with_image(
            &format!("{tag}_prelit"),
            Some(solid_rgba(255, 255, 255, 255)),
        )
        .with_program(&shared::programs::PAL5_PRELIT_LIT_PROGRAM)
        .with_blend(BlendMode::Opaque)
        .with_depth(DepthMode::TestWriteLessEqual)
        .with_cull(CullMode::None);
        attach_quad(renderer, &scene, &format!("{tag}_q0"), vb0, idx0, &mat0);

        let (vb1, idx1) = make_quad_pos_norm_uv(-2.0);
        let mat1 = SimpleMaterialDef::create_with_image(
            &format!("{tag}_blue"),
            Some(solid_rgba(20, 20, 240, 255)),
        )
        .with_blend(BlendMode::Opaque)
        .with_depth(DepthMode::TestWriteLessEqual)
        .with_cull(CullMode::None);
        attach_quad(renderer, &scene, &format!("{tag}_q1"), vb1, idx1, &mat1);
        scene
    };

    // Plain scene: default preparer draws both entities; entity 0 (closer) wins
    // with yellow `custom_frame_params`.
    let plain_scene = make_two_quad_scene(&renderer, "plain_mv");
    let mut light_plain = SceneLighting::default();
    light_plain.ambient = [0.0, 0.0, 0.0];
    shared::openpal5::presentation::set_prelit_colors(
        &mut light_plain,
        Some(([0.9, 0.9, 0.0], [0.0, 0.0, 0.0])),
    );
    plain_scene.set_lighting(light_plain);

    // Preview A: custom preparer keeps only entity 0 and drives it RED via `custom_frame_params`.
    let preview_a = make_two_quad_scene(&renderer, "prev_a_mv");
    let mut light_a = SceneLighting::default();
    light_a.ambient = [0.0, 0.0, 0.0];
    shared::openpal5::presentation::set_prelit_colors(
        &mut light_a,
        Some(([0.9, 0.0, 0.0], [0.0, 0.0, 0.0])),
    );
    preview_a.set_lighting(light_a);
    preview_a
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(SubsetPreviewPreparer {
            keep_entity_index: 0,
        }));

    // Preview B: custom preparer keeps only entity 1 (solid blue, occluded in plain scene)
    // and carries distinct GREEN `custom_frame_params`.
    let preview_b = make_two_quad_scene(&renderer, "prev_b_mv");
    let mut light_b = SceneLighting::default();
    light_b.ambient = [0.0, 0.0, 0.0];
    shared::openpal5::presentation::set_prelit_colors(
        &mut light_b,
        Some(([0.0, 0.9, 0.0], [0.0, 0.0, 0.0])),
    );
    preview_b.set_lighting(light_b);
    preview_b
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(SubsetPreviewPreparer {
            keep_entity_index: 1,
        }));

    // Preview C: custom preparer keeps entity 0 and drives it GREEN via `custom_frame_params`,
    // proving uniform isolation on the same shader & renderer right after Preview A (RED).
    let preview_c = make_two_quad_scene(&renderer, "prev_c_mv");
    let mut light_c = SceneLighting::default();
    light_c.ambient = [0.0, 0.0, 0.0];
    shared::openpal5::presentation::set_prelit_colors(
        &mut light_c,
        Some(([0.0, 0.9, 0.0], [0.0, 0.0, 0.0])),
    );
    preview_c.set_lighting(light_c);
    preview_c
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(SubsetPreviewPreparer {
            keep_entity_index: 0,
        }));

    // Interleave renders: plain -> preview_a -> preview_c -> preview_b -> plain.
    let px_plain_1 = center_pixel(
        &renderer.render_scene_rgba(&plain_scene, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    let px_a = center_pixel(
        &renderer.render_scene_rgba(&preview_a, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    let px_c = center_pixel(
        &renderer.render_scene_rgba(&preview_c, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    let px_b = center_pixel(
        &renderer.render_scene_rgba(&preview_b, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    let px_plain_2 = center_pixel(
        &renderer.render_scene_rgba(&plain_scene, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );

    assert!(
        px_plain_1[0] > 100 && px_plain_1[1] > 100 && px_plain_1[2] < 50,
        "plain baseline expected yellow from custom_frame_params, got {px_plain_1:?}"
    );
    assert!(
        px_a[0] > 100 && px_a[1] < 50 && px_a[2] < 50,
        "preview A expected red from custom_frame_params, got {px_a:?}"
    );
    assert!(
        px_c[1] > 100 && px_c[0] < 50 && px_c[2] < 50,
        "preview C expected green from custom_frame_params, got {px_c:?}"
    );
    assert!(
        px_b[2] > 200 && px_b[0] < 50 && px_b[1] < 50,
        "preview B expected blue (entity 1 selected by entity_index), got {px_b:?}"
    );
    assert_eq!(
        px_plain_1, px_plain_2,
        "plain scene output must not drift after custom previews"
    );
}
