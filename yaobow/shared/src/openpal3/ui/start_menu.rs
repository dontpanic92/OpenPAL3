use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    audio::AudioMemorySource,
    comdef::{IDirector, IDirectorImpl, IUiHost, IUiLayerImpl},
    input::Key,
    ui::{UiInputFrame, UiPadInput, UiPointer, UiRect, UiSurface},
};
use radiance_scripting::{
    comdef::services::{IAudioSource, IInputService},
    movie_view::{MovieFit, MovieView},
};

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
    clouds: [Vec<Cloud>; 3],
    intro: MovieView,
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
        let intro = service
            .play_intro_movie(asset_path)
            .map_or_else(MovieView::default, MovieView::new);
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
        if !s.intro.is_active() {
            if let Some(bgm) = &self.bgm {
                bgm.play(true);
            }
        }
        s.closing = false;
        s.taiji = TaijiMotion::default();
        s.cover_input = self
            .art
            .as_ref()
            .map_or_else(Default::default, CoverArt::controls);
        s.credits = CreditsRoll::default();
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
        s.intro.stop();
        s.movies.movie.stop();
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
                if s.mode == Mode::Dream && !s.movies.movie.is_active() {
                    if let Some(handle) = self
                        .service
                        .replay_movie(&self.asset_path, s.movies.selected)
                    {
                        s.movies.movie = MovieView::new(handle);
                    } else {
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
        let pressed = |key: Key| self.input.key_pressed(key as i32);
        let pad = UiPadInput::from_state(pressed, |axis| self.input.axis(axis as i32));
        let escape = pressed(Key::Escape);
        let frame = UiInputFrame {
            pointer: UiPointer::new(
                [ui.mouse_pos_x(), ui.mouse_pos_y()],
                ui.mouse_down(0),
                ui.mouse_clicked(0),
            ),
            other_pointer_pressed: ui.mouse_clicked(1),
            keyboard_pressed: escape,
            pad,
        };
        let had_intro = s.intro.is_active();
        let closing = s.closing;
        if !had_intro && s.mode == Mode::Main {
            s.taiji.advance(closing);
        }
        if let Some(bgm) = &self.bgm {
            bgm.update();
        }
        if !had_intro
            && s.mode == Mode::Main
            && let Some(art) = &self.art
        {
            art.advance_clouds(&mut s.clouds, dt);
        }
        if s.intro.update(escape || pad.back).is_some()
            && let Some(bgm) = &self.bgm
        {
            bgm.play(true);
        }
        if !s.intro.is_active()
            && !s.movies.movie.is_active()
            && let Some((cursor, _assets)) = &self.cursor
        {
            let dpi_scale = UiSurface::dpi_scale(&ui);
            radiance_scripting::services::ui_host::with_ui_frame(|ui, textures| {
                cursor.draw_menu(
                    ui,
                    dpi_scale,
                    #[cfg(windows)]
                    Some(_assets.vfs()),
                    |id| textures.resolve(id),
                );
            });
        }
        if let Some(atlas) = &self.atlas {
            if matches!(s.mode, Mode::Dream | Mode::Bbty) {
                ui.fill_rect(
                    0.,
                    0.,
                    ui.display_size_x() as f32,
                    ui.display_size_y() as f32,
                    0.,
                    0.,
                    0.,
                    1.,
                );
                let Some(([x, y], scale)) = Canvas::fitted_transform(&ui) else {
                    return;
                };
                let scale = scale as f32;
                let viewport = UiRect::new(x as f32, y as f32, 800. * scale, 600. * scale);
                let movie = s.mode == Mode::Dream;
                let gallery = if movie {
                    &mut s.movies
                } else {
                    &mut s.minigames
                };
                match gallery.paint(&ui, atlas, viewport, scale, frame, escape) {
                    GalleryAction::None => {}
                    GalleryAction::Return { clicked } => {
                        if clicked {
                            self.play_sound(SaveBrowserSound::Select);
                        }
                        s.mode = Mode::Main;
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
                    let (p, _) = s.browser.inspector_pointer(p);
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
                }
                if slot > 0 {
                    s.intent = Intent::Load(slot);
                    s.mode = Mode::Main;
                }
                return;
            }
        }
        let was_active = s.credits.active;
        if !had_intro && s.mode == Mode::Main {
            s.credits
                .advance(dt, ui.mouse_clicked(0) || ui.mouse_clicked(1) || pad.back);
        }
        ui.begin_window_fullscreen("##pal3_start_menu", 128);
        if ui.display_size_x() > 0 && ui.display_size_y() > 0 {
            if s.intro.is_active() {
                s.intro.draw(
                    &ui,
                    UiRect::new(
                        0.,
                        0.,
                        ui.display_size_x() as f32,
                        ui.display_size_y() as f32,
                    ),
                    MovieFit::AspectFit,
                );
            } else if let Some(art) = &self.art {
                let enabled =
                    !had_intro && !was_active && !s.carryover_prompt && s.mode == Mode::Main;
                let mut keys = [Key::Tab, Key::Enter, Key::Escape].map(pressed);
                keys[1] |= pressed(Key::Space);
                let frame = UiInputFrame {
                    keyboard_pressed: keys.contains(&true),
                    ..frame
                };
                let State {
                    clouds,
                    taiji,
                    credits,
                    batch,
                    cover_input,
                    ..
                } = &mut *s;
                if let Some((clip, scale)) = art.paint(&ui, clouds, taiji.angle, credits, batch)
                    && let Some(id) = cover_input.paint(&ui, clip, scale, frame, enabled, keys)
                {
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
    }
}
