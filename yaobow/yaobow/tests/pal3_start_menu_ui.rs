#![cfg(feature = "pal3-runtime")]

//! Native PAL3/PAL3A cover rendering, navigation, and lifecycle regressions.

use crosscom::ComRc;
use radiance::audio::{AudioMemorySource, AudioSource, AudioSourceState, Codec};
use radiance::comdef::{IDirector, IDirectorImpl, IUiHost, IUiLayer, IUiLayerImpl};
use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
use shared::openpal3::comdef::{
    IPal3SaveSlots, IPal3SaveSlotsImpl, IPal3UiAtlas, IPal3UiAtlasImpl,
};

mod openpal3 {
    pub use shared::openpal3::comdef;
}

struct TestSlots(std::rc::Rc<MovieCalls>);
shared::ComObject_Pal3SaveSlots!(crate::TestSlots);
impl IPal3SaveSlotsImpl for TestSlots {
    fn selected_slot(&self) -> i32 {
        1
    }
    fn thumbnail(&self, slot: i32) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        (self.status(slot) == 1).then(|| ComRc::from_object(Thumbnail))
    }
    fn slot_count(&self) -> i32 {
        if self.0.atlas.get() == Some(CoverKind::Pal3a) {
            99
        } else {
            36
        }
    }
    fn status(&self, slot: i32) -> i32 {
        if self.0.deletes.borrow().contains(&slot) {
            return 0;
        }
        match slot {
            1 | 36 | 98 | 99 => 1,
            2 => 2,
            _ => 0,
        }
    }
    fn scene(&self, _: i32) -> &str {
        "\u{74a7}\u{5c71}\u{5c71}\u{6d1e}\u{58f9}"
    }
    fn play_seconds(&self, _: i32) -> i32 {
        3661
    }
    fn money(&self, _: i32) -> i32 {
        321
    }
    fn member_role(&self, _: i32, index: i32) -> i32 {
        if index == 0 { 0 } else { -1 }
    }
    fn role_level(&self, _: i32, _: i32) -> i32 {
        7
    }
}

mod comdef {
    pub use radiance_scripting::comdef::*;
}

struct TestInput(
    std::rc::Rc<std::cell::Cell<bool>>,
    std::rc::Rc<std::cell::Cell<i32>>,
);
radiance_scripting::ComObject_InputService!(crate::TestInput);
impl radiance_scripting::comdef::services::IInputServiceImpl for TestInput {
    fn key_pressed(&self, key: i32) -> bool {
        (key == 38 && self.0.get()) || key == self.1.get()
    }
    fn key_pressed_or_repeated(&self, key: i32) -> bool {
        self.key_pressed(key)
    }
    fn key_down(&self, _: i32) -> bool {
        false
    }
    fn mouse_x(&self) -> f32 {
        0.
    }
    fn mouse_y(&self) -> f32 {
        0.
    }
    fn axis(&self, _: i32) -> f32 {
        0.
    }
    fn mouse_button_down(&self, _: i32) -> bool {
        false
    }
    fn mouse_button_pressed(&self, _: i32) -> bool {
        false
    }
    fn mouse_delta_x(&self) -> f32 {
        0.
    }
    fn mouse_delta_y(&self) -> f32 {
        0.
    }
    fn mouse_wheel(&self) -> f32 {
        0.
    }
}
struct Thumbnail;
radiance_scripting::ComObject_Sprite!(crate::Thumbnail);
impl radiance_scripting::comdef::services::ISpriteImpl for Thumbnail {
    fn com_id(&self) -> i32 {
        -12345
    }
    fn width(&self) -> i32 {
        160
    }
    fn height(&self) -> i32 {
        120
    }
    fn u0(&self) -> f32 {
        0.
    }
    fn v0(&self) -> f32 {
        0.
    }
    fn u1(&self) -> f32 {
        1.
    }
    fn v1(&self) -> f32 {
        1.
    }
}

struct CreditsPage;
radiance_scripting::ComObject_AtlasPage!(crate::CreditsPage);
impl radiance_scripting::comdef::services::IAtlasPageImpl for CreditsPage {
    fn width(&self) -> i32 {
        512
    }
    fn height(&self) -> i32 {
        1024
    }
    fn sprite(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> ComRc<radiance_scripting::comdef::services::ISprite> {
        assert_eq!(
            (x, y, w, h),
            (0, 0, 366, 1024),
            "native credits crop, not a squeezed 512px image"
        );
        ComRc::from_object(Thumbnail)
    }
    fn whole(&self) -> ComRc<radiance_scripting::comdef::services::ISprite> {
        panic!("credits use a crop")
    }
}
struct CreditsLoader {
    loads: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    available: bool,
}
radiance_scripting::ComObject_SpriteService!(crate::CreditsLoader);
impl radiance_scripting::comdef::services::ISpriteServiceImpl for CreditsLoader {
    fn load_sprite(
        &self,
        path: &str,
    ) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        assert_eq!(
            path,
            "/basedata/basedata/ui/Assistant/Communal/ListBoxSelPic.tga"
        );
        None
    }
    fn load_atlas_page(
        &self,
        path: &str,
    ) -> Option<ComRc<radiance_scripting::comdef::services::IAtlasPage>> {
        self.loads.borrow_mut().push(path.into());
        self.available.then(|| ComRc::from_object(CreditsPage))
    }
}

#[test]
fn credits_load_eagerly_outside_manifest_only_for_pal3() {
    use shared::openpal3::ui_atlas::{AtlasManifest, Pal3UiAtlas};
    for (kind, available) in [
        (AtlasManifest::Tli, true),
        (AtlasManifest::Tli, false),
        (AtlasManifest::Plug, true),
    ] {
        let loads = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let atlas = Pal3UiAtlas::create(
            ComRc::from_object(CreditsLoader {
                loads: loads.clone(),
                available,
            }),
            b"",
            kind,
        );
        let expected = kind == AtlasManifest::Tli && available;
        for _ in 0..2 {
            assert_eq!(atlas.has_sprite("UI\\UILIB\\ZZQ.TGA"), expected);
            assert_eq!(atlas.sprite("UI\\UILIB\\ZZQ.TGA").is_some(), expected);
        }
        assert_eq!(
            *loads.borrow(),
            if kind == AtlasManifest::Tli {
                vec!["/basedata/basedata/ui/UILib/zzq.tga"]
            } else {
                vec![]
            },
            "sprite lookups must not upload while a UI frame holds the texture cache"
        );
    }
}

#[test]
fn pal3a_atlas_exposes_uipos_coordinates_when_loaded() {
    use shared::openpal3::ui_atlas::{AtlasManifest, Pal3UiAtlas};

    let plug = b"0\r\nui\\menu\\jdhy\\wz_jdhy.tga\r\n123456\r\n0\r\n0\r\n188\r\n47\r\n1024\r\n1024\r\n1.tga\r\n1024\r\n1024\r\n0\r\n";
    let mut pos = 1u32.to_le_bytes().to_vec();
    pos.extend_from_slice(&123456u32.to_le_bytes());
    pos.extend_from_slice(&522i32.to_le_bytes());
    pos.extend_from_slice(&7i32.to_le_bytes());
    let atlas = Pal3UiAtlas::create_with_positions(
        ComRc::from_object(CreditsLoader {
            loads: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            available: false,
        }),
        plug,
        Some(&pos),
        AtlasManifest::Plug,
    );
    assert!(atlas.has_position("UI\\Menu\\JDHY\\wz_jdhy.tga"));
    assert_eq!(atlas.pos_x("ui/menu/jdhy/wz_jdhy.tga"), 522);
    assert_eq!(atlas.pos_y("ui/menu/jdhy/wz_jdhy.tga"), 7);
    assert!(!atlas.has_position("ui/menu/missing.tga"));
}

struct TestMovies;
shared::ComObject_Pal3MovieGallery!(crate::TestMovies);
impl shared::openpal3::comdef::IPal3MovieGalleryImpl for TestMovies {
    fn unlocked(&self, index: i32) -> bool {
        [0, 31, 32, 51].contains(&index)
    }
    fn title(&self, index: i32) -> &str {
        match index {
            0 => "opening",
            51 => "credits",
            _ => "another movie",
        }
    }
}

struct TestMinigames;
shared::ComObject_Pal3MinigameGallery!(crate::TestMinigames);
impl shared::openpal3::comdef::IPal3MinigameGalleryImpl for TestMinigames {
    fn unlocked(&self, index: i32) -> bool {
        matches!(index, 1 | 2)
    }
    fn description(&self, index: i32) -> &str {
        match index {
            0 => "mountain desc",
            1 => "appraisal desc",
            2 => "skiing desc",
            _ => "",
        }
    }
}

#[derive(Default)]
struct MovieCalls {
    requests: std::cell::RefCell<Vec<i32>>,
    minigames: std::cell::RefCell<Vec<i32>>,
    state: std::cell::Cell<i32>,
    missing: std::cell::Cell<bool>,
    audio: std::cell::RefCell<Vec<&'static str>>,
    atlas: std::cell::Cell<Option<CoverKind>>,
    intro: std::cell::Cell<bool>,
    bgm: std::cell::Cell<bool>,
    new_games: std::cell::Cell<usize>,
    completion_available: std::cell::Cell<bool>,
    completion_loaded: std::cell::Cell<bool>,
    completion_attempts: std::cell::Cell<usize>,
    loads: std::cell::RefCell<Vec<i32>>,
    deletes: std::cell::RefCell<Vec<i32>>,
    exits: std::cell::Cell<usize>,
    load_success: std::cell::Cell<bool>,
    minigame_success: std::cell::Cell<bool>,
}
struct TestMovie(std::rc::Rc<MovieCalls>);
shared::ComObject_VideoHandle!(crate::TestMovie);
impl radiance_scripting::comdef::services::IVideoHandleImpl for TestMovie {
    fn state(&self) -> i32 {
        self.0.state.get()
    }
    fn stop(&self) {
        self.0.state.set(0);
    }
    fn width(&self) -> i32 {
        640
    }
    fn height(&self) -> i32 {
        480
    }
    fn texture_com_id(&self) -> i32 {
        -9876
    }
    fn toggle(&self) {
        unimplemented!()
    }
    fn duration_ms(&self) -> i32 {
        1000
    }
    fn position_ms(&self) -> i32 {
        0
    }
    fn seek_ms(&self, _: i32) {
        unimplemented!()
    }
    fn restart(&self) {
        unimplemented!()
    }
    fn set_looping(&self, _: bool) {
        unimplemented!()
    }
    fn looping(&self) -> bool {
        false
    }
}
struct TestBgm(std::rc::Rc<MovieCalls>);
radiance_scripting::ComObject_AudioSource!(crate::TestBgm);
impl radiance_scripting::comdef::services::IAudioSourceImpl for TestBgm {
    fn play(&self, _: bool) {
        self.0.audio.borrow_mut().push("play");
    }
    fn pause(&self) {
        self.0.audio.borrow_mut().push("pause");
    }
    fn resume(&self) {
        self.0.audio.borrow_mut().push("resume");
    }
    fn stop(&self) {
        self.0.audio.borrow_mut().push("stop");
    }
    fn update(&self) {}
    fn state(&self) -> i32 {
        1
    }
}
struct TestPal3Service(std::rc::Rc<MovieCalls>);
yaobow_lib::ComObject_Pal3Service!(crate::TestPal3Service);
impl shared::openpal3::comdef::IPal3ServiceImpl for TestPal3Service {
    fn movie_gallery(&self, _: &str) -> Option<ComRc<shared::openpal3::comdef::IPal3MovieGallery>> {
        Some(ComRc::from_object(TestMovies))
    }
    fn minigame_gallery(
        &self,
        _: &str,
    ) -> Option<ComRc<shared::openpal3::comdef::IPal3MinigameGallery>> {
        Some(ComRc::from_object(TestMinigames))
    }
    fn start_cover_minigame(
        &self,
        _: &str,
        index: i32,
    ) -> Option<ComRc<radiance::comdef::IDirector>> {
        self.0.minigames.borrow_mut().push(index);
        self.0
            .minigame_success
            .get()
            .then(|| ComRc::from_object(NextDirector))
    }
    fn replay_movie(
        &self,
        _: &str,
        index: i32,
    ) -> Option<ComRc<radiance_scripting::comdef::services::IVideoHandle>> {
        self.0.requests.borrow_mut().push(index);
        if self.0.missing.get() {
            return None;
        }
        self.0.state.set(1);
        Some(ComRc::from_object(TestMovie(self.0.clone())))
    }
    fn create_director(&self, _: &str, _: i32) -> ComRc<radiance::comdef::IDirector> {
        unimplemented!()
    }
    fn create_adventure_director(&self, _: &str) -> ComRc<radiance::comdef::IDirector> {
        self.0.new_games.set(self.0.new_games.get() + 1);
        ComRc::from_object(NextDirector)
    }
    fn has_completion_save(&self) -> bool {
        self.0.completion_available.get()
    }
    fn create_adventure_with_completion(
        &self,
        _: &str,
    ) -> Option<ComRc<radiance::comdef::IDirector>> {
        self.0
            .completion_attempts
            .set(self.0.completion_attempts.get() + 1);
        self.0
            .completion_loaded
            .get()
            .then(|| ComRc::from_object(NextDirector))
    }
    fn load_adventure_director(
        &self,
        _: &str,
        slot: i32,
    ) -> Option<ComRc<radiance::comdef::IDirector>> {
        self.0.loads.borrow_mut().push(slot);
        self.0
            .load_success
            .get()
            .then(|| ComRc::from_object(NextDirector))
    }
    fn save_slot_exists(&self, _: i32) -> bool {
        unimplemented!()
    }
    fn save_slot_count(&self) -> i32 {
        36
    }
    fn save_slots(&self) -> ComRc<IPal3SaveSlots> {
        ComRc::from_object(TestSlots(self.0.clone()))
    }
    fn delete_save_slot(&self, slot: i32) -> bool {
        self.0.deletes.borrow_mut().push(slot);
        true
    }
    fn load_menu_bgm(
        &self,
        _: &str,
    ) -> Option<ComRc<radiance_scripting::comdef::services::IAudioSource>> {
        self.0
            .bgm
            .get()
            .then(|| ComRc::from_object(TestBgm(self.0.clone())))
    }
    fn exit_app(&self) {
        self.0.exits.set(self.0.exits.get() + 1);
    }
    fn play_intro_movie(
        &self,
        _: &str,
    ) -> Option<ComRc<radiance_scripting::comdef::services::IVideoHandle>> {
        self.0.intro.get().then(|| {
            self.0.state.set(1);
            ComRc::from_object(TestMovie(self.0.clone()))
        })
    }
    fn create_sprite_service(
        &self,
        _: &str,
    ) -> Option<ComRc<radiance_scripting::comdef::services::ISpriteService>> {
        None
    }
    fn create_ui_atlas(&self, _: &str) -> Option<ComRc<IPal3UiAtlas>> {
        self.0
            .atlas
            .get()
            .map(|kind| ComRc::from_object(CoverAtlas(kind)))
    }
}

struct NextDirector;
shared::ComObject_Pal3StartMenuDirector!(crate::NextDirector);
impl IDirectorImpl for NextDirector {
    fn activate(&self) {}
    fn update(&self, _: f32) -> Option<ComRc<IDirector>> {
        None
    }
    fn deactivate(&self) {}
}
impl IUiLayerImpl for NextDirector {
    fn render(&self, _: ComRc<IUiHost>, _: f32) {}
}

#[derive(Clone, Copy, PartialEq)]
enum CoverKind {
    Pal3,
    Pal3a,
    Sparse,
}
struct CoverAtlas(CoverKind);
mod cover_atlas {
    shared::ComObject_Pal3UiAtlas!(crate::CoverAtlas);
}
impl IPal3UiAtlasImpl for CoverAtlas {
    fn has_sprite(&self, name: &str) -> bool {
        self.sprite(name).is_some()
    }
    fn sprite(&self, name: &str) -> Option<ComRc<radiance_scripting::comdef::services::ISprite>> {
        let name = name.to_ascii_lowercase();
        if self.0 == CoverKind::Pal3a && name == "ui/menu/btn_qianchenyimeng0.tga" {
            return None;
        }
        if self.0 == CoverKind::Sparse
            && (name.ends_with("1.tga")
                || name.ends_with("2.tga")
                || name.contains("yun")
                || name.contains("zzq"))
        {
            return None;
        }
        Some(ComRc::from_object(CoverSprite(name)))
    }
    fn has_position(&self, _: &str) -> bool {
        false
    }
    fn pos_x(&self, _: &str) -> i32 {
        0
    }
    fn pos_y(&self, _: &str) -> i32 {
        0
    }
    fn native_width(&self) -> i32 {
        800
    }
    fn native_height(&self) -> i32 {
        600
    }
}
struct CoverSprite(String);
mod cover_sprite {
    radiance_scripting::ComObject_Sprite!(crate::CoverSprite);
}
fn cover_sprite_id(name: &str) -> i32 {
    name.to_ascii_lowercase()
        .bytes()
        .fold(0x811c9dc5u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(16777619)
        }) as i32
}
impl radiance_scripting::comdef::services::ISpriteImpl for CoverSprite {
    fn com_id(&self) -> i32 {
        cover_sprite_id(&self.0)
    }
    fn width(&self) -> i32 {
        if self.0.contains("taiji") {
            312
        } else if self.0.contains("btn_") {
            if self.0.contains("qianchenyimeng")
                || self.0.contains("babitongyou")
                || self.0.contains("qctm")
                || self.0.contains("yxxx")
            {
                128
            } else {
                225
            }
        } else if self.0.contains("yun") {
            96
        } else if self.0.ends_with("zzq.tga") {
            366
        } else {
            442
        }
    }
    fn height(&self) -> i32 {
        if self.0.contains("taiji") {
            417
        } else if self.0.contains("btn_") {
            if self.width() == 128 { 256 } else { 153 }
        } else if self.0.ends_with("zzq.tga") {
            1024
        } else {
            140
        }
    }
    fn u0(&self) -> f32 {
        0.125
    }
    fn v0(&self) -> f32 {
        0.25
    }
    fn u1(&self) -> f32 {
        0.75
    }
    fn v1(&self) -> f32 {
        0.875
    }
}

struct CoverHarness {
    director: ComRc<IDirector>,
    layer: ComRc<IUiLayer>,
    recorder: std::rc::Rc<RecordingUiHost>,
    ui: ComRc<IUiHost>,
    calls: std::rc::Rc<MovieCalls>,
    escape: std::rc::Rc<std::cell::Cell<bool>>,
    key: std::rc::Rc<std::cell::Cell<i32>>,
    ui_sounds: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
}

struct RecordingSound(
    &'static str,
    std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
);
impl AudioSource for RecordingSound {
    fn update(&mut self) {}
    fn play(&mut self, _: bool) {
        unreachable!("title cues should restart once");
    }
    fn restart(&mut self) {
        unreachable!("title cues should specify the loop mode");
    }
    fn restart_with_looping(&mut self, looping: bool) {
        assert!(!looping);
        self.1.lock().unwrap().push(self.0);
    }
    fn pause(&mut self) {}
    fn resume(&mut self) {}
    fn stop(&mut self) {
        if self.0 == "wa001" {
            self.1.lock().unwrap().push("stopped wa001");
        }
    }
    fn state(&self) -> AudioSourceState {
        AudioSourceState::Stopped
    }
}
impl AudioMemorySource for RecordingSound {
    fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
}

impl CoverHarness {
    fn new(kind: Option<CoverKind>, intro: bool) -> Self {
        let calls = std::rc::Rc::new(MovieCalls::default());
        calls.atlas.set(kind);
        calls.intro.set(intro);
        calls.bgm.set(true);
        let escape = std::rc::Rc::new(std::cell::Cell::new(false));
        let key = std::rc::Rc::new(std::cell::Cell::new(-1));
        let service = ComRc::<shared::openpal3::comdef::IPal3Service>::from_object(
            TestPal3Service(calls.clone()),
        );
        let ui_sounds = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sources = shared::openpal3::ui::SaveBrowserSound::ALL.map(|cue| {
            Some(Box::new(RecordingSound(cue.asset(), ui_sounds.clone()))
                as Box<dyn AudioMemorySource>)
        });
        let director = shared::openpal3::ui::Pal3StartMenuDirector::create_with_save_assets(
            service,
            ComRc::from_object(TestInput(escape.clone(), key.clone())),
            "test-assets",
            None,
            std::rc::Rc::new(std::cell::RefCell::new(sources)),
            (kind == Some(CoverKind::Pal3a)).then(|| "Inherit the completion save?".into()),
            None,
        );
        let layer = director
            .query_interface::<IUiLayer>()
            .expect("native director exposes a UI layer");
        let (recorder, ui) = RecordingUiHost::create();
        director.activate();
        Self {
            director,
            layer,
            recorder,
            ui,
            calls,
            escape,
            key,
            ui_sounds,
        }
    }
    fn frame(&self, x: f64, y: f64, down: bool, dt: f32) {
        let (w, h) = *self.recorder.display_size.borrow();
        let scale = (f64::from(w) / 800.).min(f64::from(h) / 600.);
        *self.recorder.mouse_pos.borrow_mut() = (
            ((f64::from(w) - 800. * scale) * 0.5 + x * scale) as f32,
            ((f64::from(h) - 600. * scale) * 0.5 + y * scale) as f32,
        );
        self.recorder.mouse_clicked_buttons.borrow_mut()[0] =
            down && !*self.recorder.mouse_is_down.borrow();
        self.recorder.set_mouse_down(down);
        self.recorder.calls.borrow_mut().clear();
        self.layer.render(self.ui.clone(), dt);
    }
}
fn cover_click(native: &CoverHarness, x: f64, y: f64) {
    native.frame(x, y, true, 0.016);
    native.frame(x, y, false, 0.016);
}
fn cover_update(native: &CoverHarness) -> bool {
    native.director.update(0.016).is_some()
}

fn cover_key(native: &CoverHarness, key: radiance::input::Key) {
    native.key.set(key as i32);
    native.frame(0., 0., false, 0.016);
    native.key.set(-1);
}

#[test]
fn pal3_cover_modernization_uses_pal3a_keyboard_controls() {
    use radiance::input::Key;

    let native = CoverHarness::new(Some(CoverKind::Pal3), false);
    native.recorder.set_display_size(800, 600);
    cover_key(&native, Key::Enter);
    assert!(!cover_update(&native), "there is no initial keyboard focus");
    for name in [
        "xindegushi",
        "jiudehuiyi",
        "babitongyou",
        "likaiyouxi",
        "zhizuoqun",
        "qianchenyimeng",
        "xindegushi",
    ] {
        cover_key(&native, Key::Tab);
        let id = cover_sprite_id(&format!("ui/menu/btn_{name}1.tga"));
        assert!(
            native.recorder.calls.borrow().iter().any(|call| matches!(
                call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == id
            )),
            "{name} should have focus"
        );
    }
    cover_key(&native, Key::Space);
    assert!(cover_update(&native));
    assert_eq!(native.calls.new_games.get(), 1);

    cover_key(&native, Key::Tab);
    native.frame(200., 40., false, 0.016);
    native.key.set(Key::Enter as i32);
    native.frame(200., 40., false, 0.016);
    native.key.set(-1);
    assert!(
        cover_update(&native),
        "hovered New Game overrides keyboard focus on Load"
    );
    assert_eq!(native.calls.new_games.get(), 2);

    for _ in 0..15 {
        native.frame(0., 0., false, 0.016);
    }
    cover_key(&native, Key::Escape);
    assert!(!cover_update(&native));
    assert_eq!(
        native.calls.exits.get(),
        0,
        "Exit waits for the closing animation"
    );
    for _ in 0..15 {
        native.frame(0., 0., false, 0.016);
        cover_update(&native);
    }
    assert_eq!(native.calls.exits.get(), 1);
}

#[test]
fn pal3a_cover_uses_retail_focus_order_and_pivoted_exit() {
    use radiance::input::Key;

    let native = CoverHarness::new(Some(CoverKind::Pal3a), false);
    native.recorder.set_display_size(800, 600);
    cover_key(&native, Key::Enter);
    assert!(!cover_update(&native), "there is no initial keyboard focus");
    for name in ["xdgs", "jdhy", "yxxx", "lkyx", "xjtm", "qctm", "xdgs"] {
        cover_key(&native, Key::Tab);
        let id = cover_sprite_id(&format!("ui/menu/btn_{name}1.tga"));
        assert!(
            native.recorder.calls.borrow().iter().any(|call| matches!(
                call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == id
            )),
            "{name} should have focus"
        );
    }
    cover_key(&native, Key::Space);
    assert!(cover_update(&native));
    assert_eq!(native.calls.new_games.get(), 1);

    for _ in 0..15 {
        native.frame(0., 0., false, 0.016);
    }
    let angle = |native: &CoverHarness| {
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .find_map(|call| match call {
                UiCall::RotatedImage {
                    texture_com_id,
                    rect,
                    pivot,
                    radians,
                    ..
                } if *texture_com_id == cover_sprite_id("ui/menu/taijia.tga") => {
                    assert_eq!(*rect, [192., 91., 504., 508.]);
                    assert_eq!(*pivot, [406., 590.]);
                    Some(radians.to_degrees())
                }
                _ => None,
            })
            .expect("the PAL3A taiji must rotate around its retail pivot")
    };
    assert!((angle(&native) + 82.).abs() < 0.001);
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, x0, y0, .. }
            if *texture_com_id == cover_sprite_id("ui/menu/mountaina.tga")
                && (*x0, *y0) == (183., 211.)
    )));
    cover_key(&native, Key::Escape);
    assert!(!cover_update(&native));
    native.frame(0., 0., false, 0.1);
    assert!((angle(&native) + 78.7).abs() < 0.001);
    assert_eq!(native.calls.exits.get(), 0);
    for _ in 0..15 {
        native.frame(0., 0., false, 0.016);
        cover_update(&native);
    }
    assert_eq!(native.calls.exits.get(), 1);
}

#[test]
fn cover_button_sounds_follow_accepted_releases_and_native_rejection() {
    for kind in [CoverKind::Pal3, CoverKind::Pal3a] {
        for (index, (x, y)) in [
            (150., 215.),
            (600., 215.),
            (200., 40.),
            (450., 135.),
            (200., 500.),
            (450., 500.),
        ]
        .into_iter()
        .enumerate()
        {
            let native = CoverHarness::new(Some(kind), false);
            native.recorder.set_display_size(800, 600);
            for _ in 0..18 {
                native.frame(0., 0., false, 0.1);
            }
            native.frame(x, y, false, 0.016);
            native.frame(x, y, true, 0.016);
            native.frame(799., 599., false, 0.016);
            native.frame(x, y, true, 0.016);
            native.frame(x, y, true, 0.016);
            assert!(native.ui_sounds.lock().unwrap().is_empty());
            native.frame(x, y, false, 0.016);
            native.frame(x, y, false, 0.016);
            let expected: &[_] = if kind == CoverKind::Pal3a && matches!(index, 1 | 4) {
                &[]
            } else {
                &["wa001"]
            };
            assert_eq!(native.ui_sounds.lock().unwrap().as_slice(), expected);
            if index == 2 {
                assert!(cover_update(&native));
                native.director.deactivate();
                assert_eq!(native.ui_sounds.lock().unwrap().as_slice(), ["wa001"]);
            } else if index == 5 {
                assert!(!cover_update(&native));
                cover_click(&native, 200., 40.);
                assert_eq!(
                    native.ui_sounds.lock().unwrap().as_slice(),
                    ["wa001", "wa004"]
                );
                assert_eq!(native.calls.new_games.get(), 0);
            }
        }
    }
}

#[test]
fn title_panel_return_plays_one_sound_only_on_the_accepted_click() {
    for (kind, open_x, open_y) in [
        (CoverKind::Pal3, 450., 40.),
        (CoverKind::Pal3a, 450., 135.),
        (CoverKind::Pal3, 100., 215.),
        (CoverKind::Pal3a, 150., 215.),
        (CoverKind::Pal3, 600., 215.),
    ] {
        let native = CoverHarness::new(Some(kind), false);
        native.recorder.set_display_size(800, 600);
        for _ in 0..18 {
            native.frame(0., 0., false, 0.1);
        }
        cover_click(&native, open_x, open_y);
        native.frame(0., 0., false, 0.016);
        assert_eq!(native.ui_sounds.lock().unwrap().as_slice(), ["wa001"]);
        native.ui_sounds.lock().unwrap().clear();

        native.frame(780., 560., false, 0.016);
        native.frame(780., 560., true, 0.016);
        native.frame(740., 560., false, 0.016);
        native.frame(780., 560., true, 0.016);
        native.frame(780., 560., true, 0.016);
        assert!(native.ui_sounds.lock().unwrap().is_empty());
        native.frame(780., 560., false, 0.016);
        native.frame(780., 560., false, 0.016);
        assert_eq!(native.ui_sounds.lock().unwrap().as_slice(), ["wa001"]);

        cover_click(&native, open_x, open_y);
        assert_eq!(
            native.ui_sounds.lock().unwrap().as_slice(),
            ["wa001", "wa001"]
        );
    }
}

#[test]
fn pal3a_new_game_requires_opt_in_and_does_not_silently_discard_a_failed_carryover() {
    use radiance::input::Key;

    for accept in [false, true] {
        let native = CoverHarness::new(Some(CoverKind::Pal3a), false);
        native.calls.completion_available.set(true);
        native.recorder.set_display_size(800, 600);
        for _ in 0..100 {
            native.frame(0., 0., false, 0.1);
        }
        cover_click(&native, 200., 40.);
        assert!(!cover_update(&native));
        assert_eq!(native.calls.new_games.get(), 0);
        assert_eq!(native.calls.completion_attempts.get(), 0);
        if accept {
            cover_key(&native, Key::Enter);
            assert!(!cover_update(&native));
            assert_eq!(native.calls.new_games.get(), 0);
            assert_eq!(native.calls.completion_attempts.get(), 1);
            native.calls.completion_loaded.set(true);
            cover_click(&native, 310., 287.);
            assert!(cover_update(&native));
            assert_eq!(native.calls.new_games.get(), 0);
            assert_eq!(native.calls.completion_attempts.get(), 2);
        } else {
            cover_key(&native, Key::Escape);
            assert!(cover_update(&native));
            assert_eq!(native.calls.new_games.get(), 1);
            assert_eq!(native.calls.completion_attempts.get(), 0);
        }
    }
}

#[test]
fn native_cover_reentry_captures_held_input_and_discards_deferred_actions() {
    use radiance::input::Key;
    for kind in [CoverKind::Pal3, CoverKind::Pal3a] {
        let native = CoverHarness::new(Some(kind), false);
        native.recorder.set_display_size(800, 600);
        native.frame(0., 0., false, 0.016);
        for key in [
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Enter,
            Key::Space,
        ] {
            cover_key(&native, key);
        }
        assert!(!cover_update(&native));
        assert_eq!(native.calls.new_games.get(), 0);
        assert_eq!(native.calls.exits.get(), 0);

        cover_click(&native, 450., 135.);
        native.key.set(Key::Escape as i32);
        native.frame(200., 40., true, 0.016);
        native.key.set(-1);
        native.frame(200., 40., true, 0.016);
        native.frame(200., 40., false, 0.016);
        assert!(
            !cover_update(&native),
            "browser cancellation cannot arm New Game"
        );

        native.frame(200., 40., true, 0.016);
        native.director.deactivate();
        native.director.activate();
        native.frame(200., 40., true, 0.016);
        native.frame(200., 40., false, 0.016);
        assert!(
            !cover_update(&native),
            "a held cover button cannot survive reactivation"
        );

        cover_click(&native, 200., 40.);
        native.director.deactivate();
        native.director.activate();
        assert!(
            !cover_update(&native),
            "a retired root cannot replay its deferred intent"
        );
        native.frame(0., 0., false, 0.016);
        cover_click(&native, 200., 40.);
        assert!(cover_update(&native));
        assert_eq!(native.calls.new_games.get(), 1);
    }

    for kind in [CoverKind::Pal3, CoverKind::Pal3a] {
        let native = CoverHarness::new(Some(kind), true);
        native.recorder.set_display_size(800, 600);
        native.escape.set(true);
        native.frame(200., 40., true, 0.016);
        native.escape.set(false);
        native.frame(200., 40., true, 0.016);
        native.frame(200., 40., false, 0.016);
        assert!(
            !cover_update(&native),
            "skipping the intro cannot arm New Game"
        );
        cover_click(&native, 200., 40.);
        assert!(cover_update(&native));
        native.director.deactivate();
    }

    let native = CoverHarness::new(Some(CoverKind::Pal3), false);
    native.recorder.set_display_size(800, 600);
    cover_click(&native, 100., 300.);
    cover_click(&native, 50., 70.);
    native.director.deactivate();
    native.director.activate();
    assert!(
        !cover_update(&native),
        "a deferred gallery movie cannot survive reactivation"
    );
    for key in [Key::Right, Key::Enter, Key::Space] {
        cover_key(&native, key);
    }
    assert!(
        !cover_update(&native),
        "gallery entries have no fabricated confirmation shortcut"
    );
    assert!(native.calls.requests.borrow().is_empty());
    cover_click(&native, 50., 70.);
    cover_update(&native);
    assert_eq!(*native.calls.requests.borrow(), [0]);
    native.director.deactivate();
    assert_eq!(native.calls.state.get(), 0);
    native.director.activate();
    native.frame(0., 0., false, 0.016);
    cover_click(&native, 50., 70.);
    cover_update(&native);
    assert_eq!(*native.calls.requests.borrow(), [0, 0]);
    cover_key(&native, Key::Escape);
    cover_key(&native, Key::Escape);
    cover_click(&native, 200., 40.);
    assert!(
        cover_update(&native),
        "a released gallery Back does not discard the next fresh cover click"
    );
    native.director.deactivate();
}

#[test]
fn native_cover_stops_playback_and_releases_services_without_a_script_host() {
    let native = CoverHarness::new(Some(CoverKind::Pal3), false);
    let calls = std::rc::Rc::downgrade(&native.calls);
    native.recorder.set_display_size(800, 600);
    native.frame(100., 300., true, 0.016);
    native.frame(100., 300., false, 0.016);
    native.frame(0., 0., false, 0.016);
    native.frame(50., 70., true, 0.016);
    native.frame(50., 70., false, 0.016);
    assert!(native.calls.requests.borrow().is_empty());
    native.director.update(0.016);
    assert_eq!(native.calls.state.get(), 1);
    native.director.deactivate();
    assert_eq!(native.calls.state.get(), 0);
    assert_eq!(*native.calls.audio.borrow(), ["play", "pause", "stop"]);
    drop(native);
    assert!(
        calls.upgrade().is_none(),
        "no script-root or service cycle retains the director"
    );
}

#[test]
fn native_cover_pal3_pal3a_missing_art_and_animation() {
    for kind in [
        Some(CoverKind::Pal3),
        Some(CoverKind::Pal3a),
        Some(CoverKind::Sparse),
        None,
    ] {
        let native = CoverHarness::new(kind, false);

        for (w, h) in [
            (800, 600),
            (1600, 600),
            (800, 1200),
            (400, 300),
            (333, 777),
            (1920, 1080),
            (0, 600),
            (800, 0),
        ] {
            native.recorder.set_display_size(w, h);
            native.director.activate();

            for dt in [0., 0.016, 0.1, 3., -0.05, 0.1, 0.1, 0.1] {
                native.frame(200., 40., false, dt);
                assert_eq!(
                    native
                        .recorder
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call, UiCall::ImageRect { .. })),
                    w > 0 && h > 0 && kind.is_some(),
                    "cover artwork availability at {w}x{h}"
                );
            }
            for _ in 0..15 {
                native.frame(0., 0., false, 0.016);
            }
        }
        native.recorder.set_display_size(800, 600);

        for _ in 0..100 {
            native.frame(0., 0., false, 0.1);
        }
        if kind.is_some() {
            native.frame(200., 40., true, 0.016);
            native.frame(0., 400., false, 0.016);
            assert!(!cover_update(&native));
            assert_eq!(native.calls.new_games.get(), 0);
            cover_click(&native, 200., 40.);
            assert_eq!(
                native.calls.new_games.get(),
                0,
                "director construction is deferred until update"
            );
            assert!(cover_update(&native));
            assert_eq!(native.calls.new_games.get(), 1);
        }
    }
}

#[test]
fn retail_cover_cloud_bands_straddle_the_two_mountains() {
    let cloud_ids: Vec<_> = (0..18)
        .map(|i| cover_sprite_id(&format!("ui/menu/yun{i}.tga")))
        .collect();
    let barriers = [
        "ui/menu/mountaina.tga",
        "ui/menu/mountainb.tga",
        "ui/menu/log0.tga",
    ]
    .map(cover_sprite_id);
    for (kind, counts) in [
        (CoverKind::Pal3, [10, 16, 22]),
        (CoverKind::Pal3a, [5, 5, 10]),
    ] {
        let native = CoverHarness::new(Some(kind), false);
        native.recorder.set_display_size(800, 600);
        native.frame(0., 0., false, 0.);
        let mut band = 0;
        let mut seen = [0; 3];
        let min_y = [70., 111., 238.];
        let max_y = [110., 161., 398.];
        for call in native.recorder.calls.borrow().iter() {
            match call {
                UiCall::ImageRect {
                    texture_com_id,
                    x0,
                    y0,
                    ..
                } if cloud_ids.contains(texture_com_id) => {
                    assert!(band < 3, "clouds belong behind the logo");
                    assert!((150. ..650.).contains(x0));
                    assert!((min_y[band]..max_y[band]).contains(y0));
                    seen[band] += 1;
                }
                UiCall::ImageRect { texture_com_id, .. } if barriers.contains(texture_com_id) => {
                    assert_eq!(*texture_com_id, barriers[band]);
                    band += 1;
                }
                UiCall::RotatedImage { .. } => assert_eq!(band, 3, "panels cover the logo"),
                _ => {}
            }
        }
        assert_eq!(band, 3);
        assert_eq!(seen, counts);
    }
}

#[test]
fn pal3_logo_is_drawn_between_mountains_and_taiji() {
    let native = CoverHarness::new(Some(CoverKind::Pal3), false);
    native.recorder.set_display_size(800, 600);
    for dt in [0., 0.5] {
        native.frame(0., 0., false, dt);
        let calls = native.recorder.calls.borrow();
        let layer = |name| {
            let id = cover_sprite_id(name);
            calls
                .iter()
                .position(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. }
                    | UiCall::RotatedImage { texture_com_id, .. } => *texture_com_id == id,
                    _ => false,
                })
                .expect("cover sprite not drawn")
        };
        let logo = layer("ui/menu/log0.tga");
        assert!(layer("ui/menu/mountainb.tga") < logo);
        for panel in ["ui/menu/taijia.tga", "ui/menu/taijib.tga"] {
            let panel = layer(panel);
            assert!(logo < panel && panel < layer("ui/menu/ditu.tga"));
        }
        let UiCall::ImageRect { x0, y0, x1, y1, .. } = &calls[logo] else {
            panic!("the PAL3 logo must not rotate with the panels");
        };
        assert_eq!([*x0, *y0, *x1, *y1], [200., 223., 581., 366.]);
    }
}

#[test]
fn native_cover_intro_credits_dismissal_and_closing() {
    for kind in [CoverKind::Pal3, CoverKind::Pal3a] {
        for skip in [false, true] {
            let native = CoverHarness::new(Some(kind), true);

            native.recorder.set_display_size(1600, 900);

            assert!(
                native.calls.audio.borrow().is_empty(),
                "intro must not overlap menu BGM"
            );
            native.frame(0., 0., false, 5.);
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::ImageRect { texture_com_id: -9876, x0, y0, x1, y1, .. }
                    if [*x0, *y0, *x1, *y1] == [200., 0., 1400., 900.]
            )));
            if skip {
                native.escape.set(true);
            } else {
                native.calls.state.set(0);
            }

            native.frame(0., 0., false, 0.016);
            assert_eq!(*native.calls.audio.borrow(), ["play"]);
            native.escape.set(false);

            for _ in 0..18 {
                native.frame(0., 0., false, 0.1);
            }
            cover_click(&native, 200., 500.);
            native.frame(0., 0., false, 0.1);
            if kind == CoverKind::Pal3 {
                assert!(native.recorder.calls.borrow().iter().any(|c| matches!(c,UiCall::ImageRect {texture_com_id,..} if *texture_com_id==cover_sprite_id("ui/uilib/zzq.tga"))));
                native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;

                native.frame(200., 40., true, 0.1);
                native.recorder.mouse_clicked_buttons.borrow_mut()[0] = false;

                native.frame(200., 40., true, 0.1);
                native.frame(200., 40., false, 0.1);
                cover_update(&native);
                assert_eq!(
                    native.calls.new_games.get(),
                    0,
                    "dismissal must not click through"
                );
            }
            cover_click(&native, 450., 500.);
            cover_update(&native);
            assert_eq!(native.calls.exits.get(), 0);
            for _ in 0..20 {
                native.frame(200., 40., false, 0.1);
                cover_update(&native);
            }
            assert_eq!(
                native.calls.exits.get(),
                1,
                "reverse animation exits exactly once"
            );
            native.director.deactivate();
        }
    }
}

#[test]
fn retained_ui_acceptance_pal3_title_load_commits_once_after_presentation() {
    use radiance::input::Key;
    for kind in [CoverKind::Pal3, CoverKind::Pal3a] {
        let native = CoverHarness::new(Some(kind), false);
        native.recorder.set_display_size(333, 777);
        cover_click(&native, 450., 135.);
        native.frame(0., 0., false, 0.016);
        if kind == CoverKind::Pal3 {
            cover_key(&native, Key::Down);
            cover_key(&native, Key::Enter);
            cover_key(&native, Key::Escape);
            assert!(
                native.recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::TextAt { s, .. } if s.contains("损坏")
                )),
                "Escape must not dismiss an invalid-slot notice"
            );
            cover_key(&native, Key::Enter);
            cover_key(&native, Key::Up);
            cover_key(&native, Key::Enter);
        } else {
            cover_click(&native, 100., 170.);
            cover_click(&native, 150., 540.);
            assert!(
                !native.recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::TextAt { s, .. } if s.contains("读取存档")
                )),
                "PAL3A disabled actions must not open a modal"
            );
            cover_key(&native, Key::Left);
            for key in [Key::Enter, Key::Space] {
                cover_key(&native, key);
                assert!(
                    !native.recorder.calls.borrow().iter().any(|call| matches!(
                        call, UiCall::TextAt { s, .. } if s.contains("读取存档")
                    )),
                    "neither key loads a PAL3A row without clicking Load"
                );
            }
            cover_click(&native, 150., 540.);
        }
        assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s.contains("读取存档")
        )));
        cover_key(&native, Key::Escape);
        assert!(!cover_update(&native));
        assert!(native.calls.loads.borrow().is_empty());
        if kind == CoverKind::Pal3 {
            cover_key(&native, Key::Enter);
        } else {
            cover_click(&native, 150., 540.);
        }
        cover_key(
            &native,
            if kind == CoverKind::Pal3 {
                Key::Enter
            } else {
                Key::Space
            },
        );
        assert!(
            native.calls.loads.borrow().is_empty(),
            "load is deferred outside render"
        );
        assert!(!cover_update(&native));
        assert_eq!(*native.calls.loads.borrow(), [1]);
        assert!(!cover_update(&native));
        assert_eq!(
            *native.calls.loads.borrow(),
            [1],
            "a failed load is consumed, not retried on the next update"
        );
        native.frame(0., 0., false, 0.016);
        if kind == CoverKind::Pal3 {
            for _ in 0..35 {
                cover_key(&native, Key::Down);
            }
            cover_key(&native, Key::Enter);
        } else {
            for _ in 0..9 {
                cover_key(&native, Key::Right);
            }
            for _ in 0..7 {
                cover_key(&native, Key::Down);
            }
            cover_click(&native, 150., 540.);
        }
        native.calls.load_success.set(true);
        cover_key(&native, Key::Enter);
        assert!(cover_update(&native));
        assert_eq!(
            *native.calls.loads.borrow(),
            [1, if kind == CoverKind::Pal3 { 36 } else { 98 }]
        );
    }
}

#[test]
fn native_pal3a_delete_is_confirmed_deferred_and_refreshes_the_browser_without_loading() {
    use radiance::input::Key;
    let native = CoverHarness::new(Some(CoverKind::Pal3a), false);
    native.recorder.set_display_size(1600, 900);
    cover_click(&native, 450., 135.);
    cover_click(&native, 600., 540.);
    cover_key(&native, Key::Escape);
    cover_update(&native);
    assert!(native.calls.deletes.borrow().is_empty());
    cover_click(&native, 600., 540.);
    cover_key(&native, Key::Space);
    assert!(
        native.calls.deletes.borrow().is_empty(),
        "no filesystem mutation during render"
    );
    cover_update(&native);
    assert_eq!(*native.calls.deletes.borrow(), [1]);
    assert!(native.calls.loads.borrow().is_empty());
    native.frame(0., 0., false, 0.016);
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/GameMainUI/System/load3.tga")
        )),
        "refreshing the snapshot disables the deleted slot"
    );
    cover_click(&native, 150., 540.);
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/GameMainUI/System/load3.tga")
        )),
        "disabled clicks leave the browser visible without a notice"
    );
    cover_key(&native, Key::Escape);
    cover_click(&native, 200., 40.);
    assert!(cover_update(&native));
    assert_eq!(native.calls.new_games.get(), 1);
}

#[test]
fn native_cover_galleries_playback_capture_and_deferred_minigames() {
    let native = CoverHarness::new(Some(CoverKind::Pal3), false);

    native.recorder.set_display_size(1600, 600);

    cover_click(&native, 100., 300.);
    native.frame(0., 0., false, 0.016);
    cover_click(&native, 140., 70.);
    cover_update(&native);
    assert!(
        native.calls.requests.borrow().is_empty(),
        "locked movies are inert"
    );
    for (i, x, y) in [
        (0, 50., 70.),
        (31, 700., 280.),
        (32, 50., 340.),
        (51, 320., 480.),
    ] {
        let count = native.calls.requests.borrow().len();
        cover_click(&native, x, y);
        assert_eq!(native.calls.requests.borrow().len(), count);
        cover_update(&native);
        assert_eq!(native.calls.requests.borrow().last(), Some(&i));
        native.frame(x, y, false, 0.016);
        native.escape.set(true);

        native.frame(x, y, true, 0.016);
        native.escape.set(false);

        native.frame(x, y, true, 0.016);
        native.frame(x, y, false, 0.016);
        cover_update(&native);
        assert_eq!(
            native.calls.requests.borrow().len(),
            count + 1,
            "stopping playback consumes the held click"
        );
    }
    native.calls.missing.set(true);

    cover_click(&native, 50., 70.);
    cover_update(&native);
    native.frame(0., 0., false, 0.016);
    cover_click(&native, 780., 560.);
    native.frame(0., 0., false, 0.016);
    assert_eq!(*native.calls.audio.borrow(), ["play", "pause", "resume"]);
    cover_click(&native, 650., 300.);
    native.frame(0., 0., false, 0.016);
    cover_click(&native, 100., 300.);
    cover_update(&native);
    assert!(
        native.calls.minigames.borrow().is_empty(),
        "locked minigames are inert"
    );
    cover_click(&native, 300., 300.);
    assert!(native.calls.minigames.borrow().is_empty());
    assert!(!cover_update(&native));
    native.frame(300., 300., false, 0.016);
    native.calls.minigame_success.set(true);

    cover_click(&native, 560., 300.);
    assert!(cover_update(&native));
    assert_eq!(*native.calls.minigames.borrow(), [1, 2]);
    native.director.deactivate();
}

#[test]
fn gallery_movie_keeps_pad_focus_and_consumes_only_the_dismissal_press() {
    use radiance::input::Key;

    let native = CoverHarness::new(Some(CoverKind::Pal3), false);
    native.recorder.set_display_size(1920, 900);
    cover_click(&native, 100., 300.);
    cover_click(&native, 700., 280.);
    cover_update(&native);
    assert_eq!(*native.calls.requests.borrow(), [31]);
    native.frame(0., 0., false, 0.016);
    {
        let calls = native.recorder.calls.borrow();
        assert!(calls.windows(3).any(|calls| matches!(
            calls,
            [
                UiCall::ClipRect {
                    x0: 360.,
                    y0: 0.,
                    x1: 1560.,
                    y1: 900.
                },
                UiCall::BodyEnter("clip_rect"),
                UiCall::ImageRect {
                    texture_com_id: -9876,
                    x0: 480.,
                    y0: 90.,
                    x1: 1440.,
                    y1: 810.,
                    ..
                }
            ]
        )));
    }

    cover_key(&native, Key::GamePadEast);
    assert_eq!(native.calls.state.get(), 0);
    assert_eq!(*native.calls.audio.borrow(), ["play", "pause"]);

    cover_key(&native, Key::GamePadSouth);
    cover_update(&native);
    assert_eq!(*native.calls.requests.borrow(), [31, 31]);
    native.calls.state.set(0);
    native.frame(0., 0., false, 0.016);
    cover_key(&native, Key::GamePadEast);
    assert_eq!(*native.calls.audio.borrow(), ["play", "pause", "resume"]);
}

#[test]
fn pal3a_save_load_uses_native_portraits_and_banner_and_qcym_movie_gallery() {
    use radiance::input::Key;

    let native = CoverHarness::new(Some(CoverKind::Pal3a), false);
    native.recorder.set_display_size(1600, 900);

    // Standalone Save/Load (JDHY): banner + PAL3A 1dk portrait on slot 1, PAL3 jtdk only on slot 99.
    cover_click(&native, 450., 135.);
    native.frame(0., 0., false, 0.016);
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/Menu/JDHY/wz_jdhy.tga")
        )),
        "PAL3A standalone JDHY must blit its wz_jdhy.tga header banner"
    );
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/GameMainUI/System/1dk.tga")
        )),
        "PAL3A slots 1..=98 must use 1dk/1zc..5dk/5zc portraits"
    );
    assert!(
        !native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/GameMainUI/System/jtdk.tga")
        )),
        "PAL3 jt..cq portraits must not be used for PAL3A slot 1"
    );
    // Navigate to group 9, slot 99 (PAL3 completion save) and verify jtdk.tga is used there.
    for _ in 0..9 {
        cover_key(&native, Key::Right);
    }
    for _ in 0..8 {
        cover_key(&native, Key::Down);
    }
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/GameMainUI/System/jtdk.tga")
        )),
        "PAL3A slot 99 (PAL3 completion save) must use PAL3 jtdk/jt portraits"
    );
    cover_key(&native, Key::Escape);
    native.frame(0., 0., false, 0.016);

    cover_click(&native, 150., 300.);
    native.frame(0., 0., false, 0.016);
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/menu/qcym/wz_qcym.tga")
        )),
        "PAL3A QCYM must blit wz_qcym.tga"
    );
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/menu/qcym/A0.tga")
        )),
        "PAL3A QCYM must blit unlocked A0.tga"
    );
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/menu/qcym/dt.tga")
        )),
        "PAL3A QCYM must blit dt.tga for locked slots"
    );
    assert!(
        native.recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == cover_sprite_id("ui/menu/qcym/smk.tga")
        )),
        "PAL3A QCYM must blit smk.tga description frame"
    );
    // Click unlocked slot 0 (x = 50..153, y = 59..135) and confirm replay dispatch.
    cover_click(&native, 100., 95.);
    assert!(!cover_update(&native));
    assert_eq!(*native.calls.requests.borrow(), [0]);
    native.director.deactivate();
}
