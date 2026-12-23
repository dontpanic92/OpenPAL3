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

#[test]
#[ignore]
fn gpu_frame_plan_reordering_and_omission_are_authoritative() {
    let mut renderer = HeadlessSceneRenderer::try_new(64, 64)
        .expect("Vulkan headless renderer requires a Vulkan ICD / MoltenVK");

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

    struct SkipFirstPreparer;
    impl ScenePreparer for SkipFirstPreparer {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            let mut view = DefaultScenePreparer.prepare_view(ctx);
            let draws: Vec<PreparedDraw> = (1..ctx.candidates.len())
                .map(|candidate_index| PreparedDraw { candidate_index })
                .collect();
            view.custom_draws = Some(draws);
            view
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

    // 1. Default order draws one of the two coplanar quads last (red or blue).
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
    if default_is_blue {
        assert!(
            px_rev[0] > 200 && px_rev[2] < 30,
            "reversed FramePlan order should flip blue -> red, got {px_rev:?}"
        );
    } else {
        assert!(
            px_rev[2] > 200 && px_rev[0] < 30,
            "reversed FramePlan order should flip red -> blue, got {px_rev:?}"
        );
    }

    // 3. Omitting candidate 0 leaves only candidate 1 (which drew last in default order).
    scene_default
        .inner::<CoreScene>()
        .set_scene_preparer(Rc::new(SkipFirstPreparer));
    let px_skip = center_pixel(
        &renderer.render_scene_rgba(&scene_default, [0.0, 0.0, 0.0, 1.0]),
        64,
        64,
    );
    assert_eq!(
        px_skip, px_default,
        "omitting candidate 0 should leave candidate 1 (matching default winner)"
    );
}

#[cfg(feature = "pal3-runtime")]
#[test]
#[ignore]
fn gpu_pal3_lightmap_and_actor_lighting_rules() {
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
                ambient: [0.0, 0.0, 0.0],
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
                ambient: [0.0, 0.0, 0.0],
                attenuation: [1.0, 0.0, 0.0],
                affects_baked: false,
            }),
        });
        scene.set_lighting(lighting);

        let (vb, idx) = if use_uv2 {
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
    assert!(
        px_pal4[2] > px_pal4[0] + 50,
        "PAL4_EFFECT_PROGRAM should render blue quad, got {px_pal4:?}"
    );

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
