use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    audio::AudioMemorySource,
    comdef::{IDirector, IDirectorImpl, IUiHost, IUiLayerImpl},
    input::Key,
};
use radiance_scripting::comdef::services::{IAudioSource, IInputService, IVideoHandle};

use super::{
    canvas::{Canvas, Pointer},
    confirmation::{ConfirmationDialog, ConfirmationInput, shortcut},
    cover::{Batch, Cloud, CoverArt, CoverInput, CreditsRoll, PAL3_BUTTON, TaijiMotion},
    field_cursor::FieldCursor,
    gallery::{Gallery, GalleryAction, Snapshot},
    save_font::SaveFont,
    save_load::{Browser, BrowserKeys, SaveBrowserSound},
};
use crate::openpal3::{
    asset_manager::AssetManager,
    comdef::{IPal3Service, IPal3UiAtlas},
};

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Main,
    Load,
    Dream,
    Bbty,
}
#[derive(Default)]
enum Intent {
    #[default]
    None,
    NewGame,
    StartGame(bool),
    Exit,
    Load(i32),
    Delete(i32),
    ReplayMovie,
    PlayMinigame,
}

#[derive(Default)]
struct State {
    mode: Mode,
    intent: Intent,
    closing: bool,
    taiji: TaijiMotion,
    cover_input: CoverInput,
    credits: CreditsRoll,
    cover_input_blocked: bool,
    activation_pending: bool,
    clouds: [Vec<Cloud>; 3],
    intro: Option<ComRc<IVideoHandle>>,
    browser: Browser,
    load_prev_down: bool,
    carryover_prompt: bool,
    carryover_failed: bool,
    carryover_dialog: ConfirmationDialog,
    movies: Gallery,
    minigames: Gallery,
    batch: Batch,
}

pub type Pal3TitleSounds =
    Rc<RefCell<[Option<Box<dyn AudioMemorySource>>; SaveBrowserSound::ALL.len()]>>;

pub struct Pal3StartMenuDirector {
    service: ComRc<IPal3Service>,
    input: ComRc<IInputService>,
    asset_path: String,
    atlas: Option<ComRc<IPal3UiAtlas>>,
    art: Option<CoverArt>,
    cursor: Option<(FieldCursor, Rc<AssetManager>)>,
    bgm: Option<ComRc<IAudioSource>>,
    sounds: Pal3TitleSounds,
    carryover_text: Option<String>,
    state: RefCell<State>,
}

ComObject_Pal3StartMenuDirector!(super::Pal3StartMenuDirector);

impl Pal3StartMenuDirector {
    pub fn create(
        service: ComRc<IPal3Service>,
        input: ComRc<IInputService>,
        asset_path: &str,
    ) -> ComRc<IDirector> {
        Self::create_with_save_assets(
            service,
            input,
            asset_path,
            None,
            Default::default(),
            None,
            None,
        )
    }

    pub fn create_with_save_assets(
        service: ComRc<IPal3Service>,
        input: ComRc<IInputService>,
        asset_path: &str,
        font: Option<Rc<SaveFont>>,
        sounds: Pal3TitleSounds,
        carryover_text: Option<String>,
        assets: Option<Rc<AssetManager>>,
    ) -> ComRc<IDirector> {
        let atlas = service.create_ui_atlas(asset_path);
        let bgm = service.load_menu_bgm(asset_path);
        let art = atlas.as_ref().map(CoverArt::load);
        let clouds = art
            .as_ref()
            .map_or_else(Default::default, CoverArt::spawn_clouds);
        let intro = service.play_intro_movie(asset_path);
        let cursor = assets.and_then(|assets| {
            let sprites = service.create_sprite_service(asset_path)?;
            Some((FieldCursor::load_menu(&sprites), assets))
        });
        let mut browser = Browser::new(atlas.as_ref().is_some_and(|a| a.has_sprite(PAL3_BUTTON)));
        browser.font = font;
        ComRc::from_object(Self {
            service,
            input,
            asset_path: asset_path.into(),
            atlas,
            art,
            cursor,
            bgm,
            sounds,
            carryover_text,
            state: RefCell::new(State {
                browser,
                clouds,
                intro,
                ..State::default()
            }),
        })
    }

    fn play_sound(&self, cue: SaveBrowserSound) {
        if let Some(sound) = &mut self.sounds.borrow_mut()[cue as usize] {
            sound.restart_with_looping(false);
        }
    }

    fn dispatch(&self, s: &mut State, wid: i32) {
        if s.credits.active || s.cover_input_blocked || s.carryover_prompt || s.mode != Mode::Main {
            return;
        }
        if s.closing {
            // The cover rejection and the save scrollbar use the same wa004 sample.
            self.play_sound(SaveBrowserSound::Scroll);
            return;
        }
        match wid {
            3 => s.intent = Intent::NewGame,
            6 => s.intent = Intent::Exit,
            2 => {
                s.browser.begin(self.service.save_slots(), false);
                s.load_prev_down = false;
                s.mode = Mode::Load;
            }
            5 => {
                if self
                    .atlas
                    .as_ref()
                    .is_some_and(|a| a.has_sprite(PAL3_BUTTON) && a.has_sprite("ui/uilib/zzq.tga"))
                {
                    s.credits.open();
                } else {
                    return;
                }
            }
            1 => {
                let Some(atlas) = &self.atlas else {
                    return;
                };
                let supported = if atlas.has_sprite(PAL3_BUTTON) {
                    atlas.sprite("ui/menu/qcym/background.tga").is_some()
                } else {
                    atlas.has_sprite("ui/menu/background.tga")
                        && atlas.has_sprite("ui/menu/qcym/dt.tga")
                };
                if !supported {
                    return;
                }
                if let Some(snapshot) = self.service.movie_gallery(&self.asset_path) {
                    s.movies.begin(Snapshot::Movies(snapshot));
                    s.mode = Mode::Dream;
                    if let Some(bgm) = &self.bgm {
                        bgm.pause();
                    }
                } else {
                    return;
                }
            }
            4 => {
                let Some(atlas) = &self.atlas else {
                    return;
                };
                if !atlas.has_sprite(PAL3_BUTTON)
                    || atlas.sprite("ui/menu/bbty/background.tga").is_none()
                {
                    return;
                }
                if let Some(snapshot) = self.service.minigame_gallery(&self.asset_path) {
                    s.minigames.begin(Snapshot::Minigames(snapshot));
                    s.mode = Mode::Bbty;
                } else {
                    return;
                }
            }
            _ => return,
        }
        self.play_sound(SaveBrowserSound::Select);
    }
}

impl IDirectorImpl for Pal3StartMenuDirector {
    fn activate(&self) {
        let mut s = self.state.borrow_mut();
        if s.intro.is_none() {
            if let Some(bgm) = &self.bgm {
                bgm.play(true);
            }
        }
        s.closing = false;
        s.taiji = TaijiMotion::default();
        s.cover_input = CoverInput::default();
        s.credits = CreditsRoll::default();
        s.cover_input_blocked = false;
        s.activation_pending = true;
        s.intent = Intent::None;
        s.load_prev_down = true;
        s.carryover_prompt = false;
        match s.mode {
            Mode::Load => s.browser.begin(self.service.save_slots(), false),
            Mode::Dream => {
                if let Some(snapshot) = self.service.movie_gallery(&self.asset_path) {
                    s.movies.begin(Snapshot::Movies(snapshot));
                    if let Some(bgm) = &self.bgm {
                        bgm.pause();
                    }
                } else {
                    s.mode = Mode::Main;
                }
            }
            Mode::Bbty => {
                if let Some(snapshot) = self.service.minigame_gallery(&self.asset_path) {
                    s.minigames.begin(Snapshot::Minigames(snapshot));
                } else {
                    s.mode = Mode::Main;
                }
            }
            Mode::Main => {}
        }
    }

    fn deactivate(&self) {
        let mut s = self.state.borrow_mut();
        s.intent = Intent::None;
        if let Some(movie) = s.intro.take() {
            movie.stop();
        }
        if let Some(movie) = s.movies.movie.take() {
            movie.stop();
        }
        if let Some(bgm) = &self.bgm {
            bgm.stop();
        }
        let mut sounds = self.sounds.borrow_mut();
        for cue in SaveBrowserSound::ALL {
            if cue != SaveBrowserSound::Select
                && let Some(sound) = &mut sounds[cue as usize]
            {
                sound.stop();
            }
        }
    }

    fn update(&self, _dt: f32) -> Option<ComRc<IDirector>> {
        for sound in self.sounds.borrow_mut().iter_mut().flatten() {
            sound.update();
        }
        let mut s = self.state.borrow_mut();
        if s.closing {
            let finished = s.taiji.angle <= 0.;
            s.intent = Intent::None;
            if finished {
                s.closing = false;
                drop(s);
                self.service.exit_app();
            }
            return None;
        }
        let intent = std::mem::take(&mut s.intent);
        drop(s);
        match intent {
            Intent::NewGame => {
                if self.carryover_text.is_some() && self.service.has_completion_save() {
                    let mut s = self.state.borrow_mut();
                    s.carryover_prompt = true;
                    s.carryover_failed = false;
                    s.carryover_dialog.reset();
                    s.load_prev_down = false;
                    return None;
                }
                return Some(self.service.create_adventure_director(&self.asset_path));
            }
            Intent::StartGame(false) => {
                return Some(self.service.create_adventure_director(&self.asset_path));
            }
            Intent::StartGame(true) => {
                let director = self
                    .service
                    .create_adventure_with_completion(&self.asset_path);
                if director.is_none() {
                    self.state.borrow_mut().carryover_failed = true;
                }
                return director;
            }
            Intent::Load(slot) => {
                let director = self.service.load_adventure_director(&self.asset_path, slot);
                if director.is_none() {
                    let slots = self.service.save_slots();
                    let mut s = self.state.borrow_mut();
                    s.mode = Mode::Load;
                    s.browser.slots = Some(slots);
                    s.browser.feedback = "读取失败，存档可能已经改变".into();
                }
                return director;
            }
            Intent::Delete(slot) => {
                let deleted = self.service.delete_save_slot(slot);
                let slots = self.service.save_slots();
                let mut s = self.state.borrow_mut();
                s.browser.slots = Some(slots);
                s.browser.feedback = if deleted {
                    "删除成功"
                } else {
                    "删除失败，存档可能已经改变"
                }
                .into();
            }
            Intent::Exit => {
                let mut s = self.state.borrow_mut();
                s.closing = true;
                s.taiji.step = 2.8;
            }
            Intent::ReplayMovie => {
                let mut s = self.state.borrow_mut();
                if s.mode == Mode::Dream && s.movies.movie.is_none() {
                    s.movies.movie = self
                        .service
                        .replay_movie(&self.asset_path, s.movies.selected);
                    if s.movies.movie.is_none() {
                        s.movies.feedback = "无法播放此动画".into();
                    }
                }
            }
            Intent::PlayMinigame => {
                let mut s = self.state.borrow_mut();
                if s.mode == Mode::Bbty {
                    let director = self
                        .service
                        .start_cover_minigame(&self.asset_path, s.minigames.selected);
                    if director.is_none() {
                        s.minigames.feedback = "尚未解锁此小游戏".into();
                    }
                    return director;
                }
            }
            Intent::None => {}
        }
        None
    }
}

impl IUiLayerImpl for Pal3StartMenuDirector {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        let dt = f64::from(dt).max(0.);
        let mut s = self.state.borrow_mut();
        if s.activation_pending {
            s.activation_pending = false;
            ui.set_press_latch(-1);
            s.cover_input_blocked = ui.mouse_down(0) && !ui.mouse_clicked(0);
        }
        let closing = s.closing;
        if s.intro.is_none() && s.mode == Mode::Main {
            s.taiji.advance(closing);
        }
        if let Some(bgm) = &self.bgm {
            bgm.update();
        }
        if s.intro.is_none()
            && s.mode == Mode::Main
            && let Some(art) = &self.art
        {
            art.advance_clouds(&mut s.clouds, dt);
        }
        if let Some(intro) = s.intro.clone() {
            if intro.state() == 0 || self.input.key_pressed(Key::Escape as i32) {
                intro.stop();
                s.intro = None;
                s.cover_input_blocked = true;
                if let Some(bgm) = &self.bgm {
                    bgm.play(true);
                }
            }
        }
        if s.intro.is_none()
            && s.movies.movie.is_none()
            && let Some((cursor, _assets)) = &self.cursor
        {
            radiance_scripting::services::ui_host::with_ui_frame(|ui, textures| {
                cursor.draw_menu(
                    ui,
                    #[cfg(windows)]
                    Some(_assets.vfs()),
                    |id| textures.resolve(id),
                );
            });
        }
        if let Some(atlas) = &self.atlas {
            if matches!(s.mode, Mode::Dream | Mode::Bbty) {
                let movie = s.mode == Mode::Dream;
                let escape = self.input.key_pressed(Key::Escape as i32);
                let action = if movie {
                    s.movies.paint(&ui, atlas, escape)
                } else {
                    s.minigames.paint(&ui, atlas, escape)
                };
                match action {
                    GalleryAction::None => {}
                    GalleryAction::Return { clicked } => {
                        if clicked {
                            self.play_sound(SaveBrowserSound::Select);
                        }
                        s.mode = Mode::Main;
                        s.cover_input_blocked = ui.mouse_down(0) || ui.mouse_down(1);
                        if movie && let Some(bgm) = &self.bgm {
                            bgm.resume();
                        }
                    }
                    GalleryAction::Play => {
                        s.intent = if movie {
                            Intent::ReplayMovie
                        } else {
                            Intent::PlayMinigame
                        };
                    }
                }
                return;
            }
            if s.mode == Mode::Load {
                let down = ui.mouse_down(0);
                let previous = s.load_prev_down;
                s.browser.keys = BrowserKeys::read(&self.input);
                let slot = if let Some(c) = Canvas::fitted(&ui, Some(atlas)) {
                    let p = Pointer {
                        x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
                        y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
                        press: down && !previous,
                        release: !down && previous,
                        down,
                    };
                    s.browser.paint(&c, true, p, false)
                } else {
                    0
                };
                s.load_prev_down = down;
                for cue in s.browser.take_sounds() {
                    self.play_sound(cue);
                }
                let delete = std::mem::take(&mut s.browser.delete_requested);
                if delete > 0 {
                    s.intent = Intent::Delete(delete);
                }
                if slot == -1 {
                    s.mode = Mode::Main;
                    s.cover_input_blocked = ui.mouse_down(0) || ui.mouse_down(1);
                }
                if slot > 0 {
                    s.intent = Intent::Load(slot);
                    s.mode = Mode::Main;
                }
                return;
            }
        }
        let was_active = s.credits.active;
        if s.intro.is_none() && s.mode == Mode::Main {
            s.credits
                .advance(dt, ui.mouse_clicked(0) || ui.mouse_clicked(1));
        }
        if was_active && !s.credits.active {
            s.cover_input_blocked = true;
        }
        ui.begin_window_fullscreen("##pal3_start_menu", 128);
        if ui.display_size_x() > 0 && ui.display_size_y() > 0 {
            if let Some(intro) = &s.intro {
                let w = f64::from(intro.width());
                let h = f64::from(intro.height());
                if w > 0. && h > 0. {
                    let vw = f64::from(ui.display_size_x());
                    let vh = f64::from(ui.display_size_y());
                    let scale = (vw / w).min(vh / h);
                    let width = w * scale;
                    let height = h * scale;
                    let x = (vw - width) * 0.5;
                    let y = (vh - height) * 0.5;
                    ui.image_rect(
                        intro.texture_com_id(),
                        x as f32,
                        y as f32,
                        (x + width) as f32,
                        (y + height) as f32,
                        0.,
                        0.,
                        1.,
                        1.,
                    );
                }
            } else if let Some(art) = &self.art {
                let keyboard = !s.cover_input_blocked
                    && !s.carryover_prompt
                    && !s.credits.active
                    && s.mode == Mode::Main;
                let escape = keyboard && self.input.key_pressed(Key::Escape as i32);
                s.cover_input.tab = keyboard && self.input.key_pressed(Key::Tab as i32);
                s.cover_input.confirm = keyboard
                    && (self.input.key_pressed(Key::Enter as i32)
                        || self.input.key_pressed(Key::Space as i32));
                let State {
                    clouds,
                    taiji,
                    credits,
                    batch,
                    cover_input,
                    ..
                } = &mut *s;
                let click = art.paint(&ui, clouds, taiji.angle, credits, batch, cover_input);
                if let Some(id) = if escape { Some(6) } else { click } {
                    self.dispatch(&mut s, id);
                }
            } else {
                ui.text_at(
                    20.,
                    20.,
                    1.,
                    1.,
                    1.,
                    1.,
                    "PAL3 start menu: UI_opt.tli not found in basedata.cpk.",
                );
                ui.text_at(20., 50., 1., 1., 1., 1., "Close the window to quit.");
            }
            if !ui.mouse_down(0) {
                ui.set_press_latch(-1);
            }
            if s.carryover_prompt
                && let Some(canvas) = Canvas::fitted(&ui, self.atlas.as_ref())
                && let Some(text) = &self.carryover_text
            {
                let down = ui.mouse_down(0);
                let p = Pointer {
                    x: (f64::from(ui.mouse_pos_x()) - canvas.x) / canvas.scale,
                    y: (f64::from(ui.mouse_pos_y()) - canvas.y) / canvas.scale,
                    press: ui.mouse_clicked(0),
                    release: !down && s.load_prev_down,
                    down,
                };
                s.load_prev_down = down;
                let text = if s.carryover_failed {
                    "读取通关存档失败，是否重试？"
                } else {
                    text
                };
                let font = s.browser.font.clone();
                let enter = self.input.key_pressed(Key::Enter as i32);
                let escape = self.input.key_pressed(Key::Escape as i32);
                if let Some(yes) = s.carryover_dialog.standard(
                    &canvas,
                    font.as_deref(),
                    text,
                    p,
                    ConfirmationInput::prefer(true, shortcut(enter && !escape, escape), false),
                ) {
                    s.carryover_dialog.reset();
                    s.intent = Intent::StartGame(yes);
                }
            }
        }
        ui.end_window_fullscreen();
        if was_active || s.cover_input_blocked {
            ui.set_press_latch(-1);
            if !ui.mouse_down(0) && !ui.mouse_down(1) {
                s.cover_input_blocked = false;
            }
        }
    }
}
