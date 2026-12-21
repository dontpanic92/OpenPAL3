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
fn installed_new_game_plays_opening_through_player_control() {
    use crate::openpal5::{create_story_director, director::Pal5StoryDirector};
    use crosscom::ComRc;
    use radiance::application::Application;
    use radiance::comdef::{IApplication, IApplicationExt};
    use radiance::imgui::MouseInput;

    struct OpeningLog;
    impl log::Log for OpeningLog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            eprintln!("{}: {}", record.level(), record.args());
        }
        fn flush(&self) {}
    }
    if log::set_logger(&OpeningLog).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    shared::video::register_opengb_video_decoders();
    let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
    let test_panic_hook = std::panic::take_hook();
    let app = ComRc::<IApplication>::from_object(Application::new());
    std::panic::set_hook(test_panic_hook);
    let callback_app = app.clone();
    app.add_engine_ready_callback(Box::new(move || {
        let app = callback_app;
        let profile_dir =
            std::env::temp_dir().join(format!("yaobow-prequel-opening-{}", std::process::id()));
        std::fs::create_dir(&profile_dir).unwrap();
        let previous_profile =
            crate::openpal5::profile::TEST_PROFILE_DIR.replace(Some(profile_dir.clone()));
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
        let started = std::time::Instant::now();
        let mut mouse_down = false;
        let mut dialog_frames = 0;
        let mut movie_presented = false;
        let mut first_scene_voiced = false;
        loop {
            engine.update(0.1);
            let c = context.borrow();
            let map = c.current_map_id;
            movie_presented |= c.is_movie_playing() && c.movie_texture.is_some();
            first_scene_voiced |= map == Some(112) && c.dialog_voice.is_some();
            assert!(!c.is_finished(), "opening script stopped on map {map:?}");
            if c.player_control && !c.is_script_active() && !c.is_movie_playing() {
                assert_eq!(map, Some(1065), "expected the opening to end in Mingzhou");
                assert!(c.leader_position().is_some(), "no player after the opening");
                break;
            }
            assert!(
                started.elapsed().as_secs() < 240,
                "opening did not hand off to gameplay on map {map:?}"
            );
            if c.dialog.is_some() {
                dialog_frames += 1;
            } else {
                dialog_frames = 0;
            }
            if mouse_down || dialog_frames >= 2 {
                mouse_down = !mouse_down;
                mouse
                    .borrow_mut()
                    .enqueue(MouseInput::Button {
                        button: MouseButton::Left,
                        down: mouse_down,
                        position: Some([10.0, 10.0]),
                    })
                    .unwrap();
                dialog_frames = 0;
            }
            drop(c);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(movie_presented, "the opening movie never displayed a frame");
        assert!(first_scene_voiced, "no voice played in the first scene");
        eprintln!("PAL5Q opening handed off to player control in Mingzhou (map 1065)");

        assert!(
            engine
                .rendering_engine()
                .borrow_mut()
                .capture_last_frame()
                .is_some(),
            "Mingzhou did not present a frame at handoff"
        );
        manager.unset_director();
        manager.unload_all_scenes();
        drop(context);
        engine.clear_ui_frame_renderer();
        crate::openpal5::profile::TEST_PROFILE_DIR.set(previous_profile);
        std::fs::remove_dir_all(profile_dir).unwrap();
        app.request_exit();
    }));
    app.initialize();
    app.run();
}
