#![cfg(target_os = "linux")]

use radiance::{
    imgui::additive::{OverlayBlend, OverlayImage, add_image},
    math::Vec3,
    radiance::UiManager,
    rendering::{
        ClipSpaceQuadDraw, FrameOutcome, MaterialDef, ProgramDesc, RenderTargetError,
        RenderingEngine, RenderingEngineOptions, TEXTURED_NO_LIGHT_PROGRAM, VulkanProgramArtifacts,
        VulkanRenderingEngine,
    },
    scene::{Camera, CoreScene},
};
use std::{cell::Cell, rc::Rc};
use winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11, window::Window};

#[test]
#[ignore = "requires X11 and a Vulkan device"]
fn preview_recovers_without_a_present_and_after_surface_replacement() {
    let event_loop = EventLoop::builder()
        .with_x11()
        .with_any_thread(true)
        .build()
        .unwrap();
    #[allow(deprecated)]
    let window = event_loop
        .create_window(
            Window::default_attributes()
                .with_inner_size(winit::dpi::PhysicalSize::new(64, 64))
                .with_visible(false),
        )
        .unwrap();
    let context = UiManager::new_headless().imgui_context();
    let mut engine =
        VulkanRenderingEngine::new(&window, &context, RenderingEngineOptions::default()).unwrap();
    let mut target = engine
        .component_factory()
        .try_create_preview_target(8, 8)
        .unwrap();
    let scene = CoreScene::create();
    let texture = imgui::TextureId::new(target.imgui_texture_id() as usize);
    context.context_mut().io_mut().display_size = [64., 64.];
    let present_preview = |engine: &mut VulkanRenderingEngine| {
        let frame = context.draw_ui(1. / 60., |ui| {
            ui.get_foreground_draw_list()
                .add_image(texture, [8., 8.], [24., 56.])
                .build();
            add_image(OverlayImage {
                texture,
                rect: [24., 8., 56., 56.],
                uv: [0., 0., 1., 1.],
                color: [1.; 4],
                rotation: 0.,
                blend: OverlayBlend::Alpha,
            });
        });
        engine.render(None, Camera::new().viewport(), frame);
        assert_eq!(engine.frame_outcome(), Some(FrameOutcome::Presented));
        let frame = engine
            .capture_last_frame()
            .expect("UI-only frame presented");
        let center = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
        let regular = ((frame.height / 2 * frame.width + frame.width / 4) * 4) as usize;
        assert_eq!(
            &frame.rgba[regular..regular + 4],
            &frame.rgba[center..center + 4]
        );
        <[u8; 4]>::try_from(&frame.rgba[center..center + 4]).unwrap()
    };

    target.set_clear_color([1., 0., 0., 1.]);
    engine
        .try_render_scene_to_target(scene.clone(), target.as_mut())
        .unwrap();
    target.set_clear_color([0., 1., 0., 1.]);
    engine
        .try_render_scene_to_target(scene.clone(), target.as_mut())
        .unwrap();
    assert_eq!(present_preview(&mut engine), [0, 255, 0, 255]);

    static UNSUPPORTED: ProgramDesc = ProgramDesc {
        id: "test.unsupported-quad",
        vulkan: VulkanProgramArtifacts::Unsupported,
        ..TEXTURED_NO_LIGHT_PROGRAM
    };
    static INVALID: ProgramDesc = ProgramDesc {
        id: "test.invalid-quad",
        vulkan: VulkanProgramArtifacts::Spirv {
            vert: &[],
            frag: &[],
        },
        ..TEXTURED_NO_LIGHT_PROGRAM
    };
    assert!(!engine.prewarm_material(&MaterialDef::builder(&INVALID).build()));
    assert!(engine.prewarm_material(&MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build()));
    let visibility = Rc::new(Cell::new(None));
    let probe = |program| {
        ClipSpaceQuadDraw::visibility_probe(
            program,
            Vec3::new(0., 0., 0.5),
            [64.; 2],
            visibility.clone(),
        )
        .unwrap()
    };
    engine.begin_frame();
    assert_eq!(engine.frame_outcome(), None);
    assert_eq!(
        engine
            .submit_quads(vec![probe(&UNSUPPORTED)])
            .err()
            .unwrap()
            .len(),
        1
    );
    assert!(engine.submit_quads(vec![probe(&INVALID)]).is_ok());
    engine.notify_resized((0, 0));
    assert!(engine.confirmed_scene_extent().is_none());
    engine.render(
        None,
        Camera::new().viewport(),
        context.draw_ui(1. / 60., |_| {}),
    );
    assert_eq!(
        engine.frame_outcome(),
        Some(FrameOutcome::SurfaceUnavailable)
    );
    assert!(engine.capture_last_frame().is_none());
    assert!(matches!(
        engine.try_render_scene_to_target(scene.clone(), target.as_mut()),
        Err(RenderTargetError::SurfaceUnavailable)
    ));
    engine.notify_resized((64, 64));
    engine.render(
        None,
        Camera::new().viewport(),
        context.draw_ui(1. / 60., |_| {}),
    );
    assert_eq!(engine.frame_outcome(), Some(FrameOutcome::TargetRecreated));
    assert_eq!(present_preview(&mut engine), [0, 255, 0, 255]);
    assert_eq!(visibility.get(), None);

    engine.begin_frame();
    assert!(engine.submit_quads(vec![probe(&INVALID)]).is_ok());
    engine.render(
        None,
        Camera::new().viewport(),
        context.draw_ui(1. / 60., |_| {}),
    );
    assert_eq!(engine.frame_outcome(), Some(FrameOutcome::Failed));
    assert_eq!(present_preview(&mut engine), [0, 255, 0, 255]);

    engine.drop_surface();
    assert!(engine.capture_last_frame().is_none());
    assert!(matches!(
        engine.try_render_scene_to_target(scene.clone(), target.as_mut()),
        Err(RenderTargetError::SurfaceUnavailable)
    ));
    engine.recreate_surface(&window).unwrap();
    target.set_clear_color([0., 0., 1., 1.]);
    engine
        .try_render_scene_to_target(scene, target.as_mut())
        .unwrap();
    assert_eq!(present_preview(&mut engine), [0, 0, 255, 255]);

    drop(engine);
    target.try_resize(4, 4).unwrap();
}
