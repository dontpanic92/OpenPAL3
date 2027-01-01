#![cfg(target_os = "linux")]

use radiance::{
    radiance::UiManager,
    rendering::{
        RenderTargetError, RenderingEngine, RenderingEngineOptions, VulkanRenderingEngine,
    },
    scene::{Camera, CoreScene},
};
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
                .add_image(texture, [8., 8.], [56., 56.])
                .build();
        });
        engine.render(None, Camera::new().viewport(), frame);
        let frame = engine
            .capture_last_frame()
            .expect("UI-only frame presented");
        let center = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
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
