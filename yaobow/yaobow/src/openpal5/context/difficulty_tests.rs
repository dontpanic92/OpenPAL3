use super::*;
use crate::openpal5::start_menu::sprite_pixels;
use fileformats::pal5::uvlist::UvListFile;
use shared::GameType;
use std::collections::HashMap;

#[test]
#[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
fn installed_mode_dialog_matches_retail() {
    let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
    let vfs = packfs::init_virtual_fs(&root, GameType::PAL5Q.pkg_key());
    let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
    let mut atlases = HashMap::new();
    for display in [[1280.0, 720.0], [1280.0, 1024.0]] {
        let picker = Picker::parse(&vfs.read_to_end(Picker::path(display)).unwrap()).unwrap();
        for picture in
            std::iter::once(picker.panel_picture).chain(picker.buttons.iter().flat_map(|button| {
                let p = button.pictures;
                [p.normal, p.hover, p.down, p.disabled]
            }))
        {
            assert!(
                sprite_pixels(&vfs, &uvlist, picture - 1, &mut atlases).is_some(),
                "unavailable mode sprite {picture}"
            );
        }
        if display[1] == 720.0 {
            assert!(
                picker
                    .fit(picker.buttons[0].rect, display)
                    .contains(637.0, 252.0)
            );
            assert!(
                picker
                    .fit(picker.buttons[START].rect, display)
                    .contains(637.0, 517.0)
            );
        }
    }
}

#[cfg(all(windows, feature = "video-bink"))]
#[test]
#[ignore = "requires PAL5Q_ASSET_PATH, Vulkan and OpenAL; opens an owned window"]
fn installed_new_game_prompts_for_difficulty_then_plays_intro() {
    use crate::openpal5::{create_story_director, director::Pal5StoryDirector};
    use crosscom::ComRc;
    use radiance::application::Application;
    use radiance::comdef::{IApplication, IApplicationExt};
    use radiance::imgui::MouseInput;

    shared::video::register_opengb_video_decoders();
    let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
    let app = ComRc::<IApplication>::from_object(Application::new());
    let callback_app = app.clone();
    app.add_engine_ready_callback(Box::new(move || {
        let app = callback_app;
        radiance_scripting::install_imgui_ui_renderer(&app);
        let story = create_story_director(
            app.clone(),
            &root,
            GameType::PAL5Q,
            #[cfg(feature = "agent")]
            None,
        )
        .expect("installed Prequel story");
        let context = story.inner::<Pal5StoryDirector>().context();
        let engine = app.engine();
        let engine = engine.borrow();
        let manager = engine.scene_manager();
        manager.set_director(story);
        let tick = || engine.update(0.25);
        for _ in 0..15 {
            tick();
        }
        let imgui = engine.ui_manager().imgui_context();
        let mouse = imgui.mouse_input();
        let mouse_button = |index: Option<usize>, down: bool| {
            let context = context.borrow();
            let picker = context.difficulty_picker.as_ref().unwrap();
            let imgui = imgui.context_mut();
            let io = imgui.io();
            let position = index.map_or([0.0, 0.0], |index| {
                let rect = picker.fit(picker.buttons[index].rect, io.display_size);
                [
                    (rect.x + rect.width * 0.5) * io.display_framebuffer_scale[0],
                    (rect.y + rect.height * 0.5) * io.display_framebuffer_scale[1],
                ]
            });
            mouse
                .borrow_mut()
                .enqueue(MouseInput::Button {
                    button: MouseButton::Left,
                    down,
                    position: Some(position),
                })
                .unwrap();
        };
        assert!(context.borrow().is_difficulty_picker_active());
        assert!(!context.borrow().is_movie_playing());
        assert_eq!(
            context
                .borrow()
                .difficulty_picker
                .as_ref()
                .unwrap()
                .selected,
            Difficulty::Normal
        );
        let frame = engine
            .rendering_engine()
            .borrow_mut()
            .capture_last_frame()
            .unwrap();
        assert_eq!(&frame.rgba[..3], &[0, 0, 0]);
        assert!(
            frame
                .rgba
                .chunks_exact(4)
                .filter(|pixel| pixel[1] > 80)
                .count()
                > 5_000,
            "mode artwork was not presented"
        );
        if let Some(dir) = std::env::var_os("PAL5_TITLE_CAPTURE_DIR") {
            image::save_buffer(
                std::path::Path::new(&dir).join("prequel-difficulty.png"),
                &frame.rgba,
                frame.width,
                frame.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        let sounds_before = context.borrow().sounds.len();
        mouse_button(Some(1), true);
        tick();
        mouse_button(Some(1), false);
        tick();
        assert_eq!(
            context.borrow().sounds.len(),
            sounds_before,
            "clicking the selected difficulty must be silent"
        );
        mouse_button(Some(2), true);
        tick();
        assert_eq!(
            context.borrow().sounds.len(),
            sounds_before + 1,
            "pressing an enabled difficulty must play its sound immediately"
        );
        assert_eq!(
            context
                .borrow()
                .difficulty_picker
                .as_ref()
                .unwrap()
                .selected,
            Difficulty::Normal
        );
        mouse_button(None, false);
        tick();
        assert_eq!(
            context
                .borrow()
                .difficulty_picker
                .as_ref()
                .unwrap()
                .selected,
            Difficulty::Normal,
            "releasing off the pressed difficulty must not select it"
        );
        mouse_button(Some(2), true);
        tick();
        mouse_button(Some(2), false);
        tick();
        assert_eq!(
            context
                .borrow()
                .difficulty_picker
                .as_ref()
                .unwrap()
                .selected,
            Difficulty::Hard
        );
        assert_eq!(context.borrow_mut().global_get_game_mode(), 2.0);
        assert!(!context.borrow().is_movie_playing());
        mouse_button(Some(START), true);
        tick();
        assert!(context.borrow().is_difficulty_picker_active());
        assert_eq!(context.borrow_mut().global_get_game_mode(), 2.0);
        mouse_button(Some(START), false);
        tick();
        assert!(!context.borrow().is_difficulty_picker_active());
        assert_eq!(context.borrow_mut().global_get_game_mode(), 3.0);
        for _ in 0..8 {
            tick();
            if context.borrow().is_movie_playing() {
                break;
            }
        }
        assert!(
            context.borrow().is_movie_playing(),
            "New Game didn't reach the opening movie"
        );
        manager.unset_director();
        app.request_exit();
    }));
    app.initialize();
    app.run();
}
