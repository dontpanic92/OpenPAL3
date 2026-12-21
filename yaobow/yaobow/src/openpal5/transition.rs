use std::cell::{Cell, RefCell};

use crosscom::ComRc;
use radiance::audio::AudioMemorySource;
use radiance::comdef::{
    IApplication, IApplicationExt, IDirector, IDirectorImpl, IUiHost, IUiLayerImpl,
};

use shared::GameType;

use super::TitleTextureCache;

pub enum TransitionAction {
    NewGame(Option<Box<dyn AudioMemorySource>>),
    PrequelNewGame,
    LoadSlot(i32),
    Dlc(u32, Option<Box<dyn AudioMemorySource>>),
}

pub struct Pal5TransitionDirector {
    app: ComRc<IApplication>,
    asset_path: String,
    game: GameType,
    texture_cache: Option<TitleTextureCache>,
    title_water_time: Cell<Option<f32>>,
    action: RefCell<Option<TransitionAction>>,
    painted: Cell<bool>,
    failed: Cell<bool>,
}

ComObject_Pal5TransitionDirector!(super::Pal5TransitionDirector);

impl Pal5TransitionDirector {
    pub fn new(
        app: ComRc<IApplication>,
        asset_path: &str,
        game: GameType,
        action: TransitionAction,
        texture_cache: Option<TitleTextureCache>,
    ) -> Self {
        Self {
            app,
            asset_path: asset_path.to_string(),
            game,
            texture_cache,
            title_water_time: Cell::new(None),
            action: RefCell::new(Some(action)),
            painted: Cell::new(false),
            failed: Cell::new(false),
        }
    }

    pub(super) fn with_title_water_time(self, seconds: Option<f32>) -> Self {
        self.title_water_time.set(seconds);
        self
    }

    fn build_story(&self) -> Option<ComRc<IDirector>> {
        let action = self.action.borrow_mut().take()?;
        let (slot, music, script, title_fade_complete) = match action {
            TransitionAction::NewGame(music) => (None, music, None, false),
            TransitionAction::PrequelNewGame => (None, None, None, true),
            TransitionAction::LoadSlot(slot) => (Some(slot), None, None, false),
            TransitionAction::Dlc(script, music) => (None, music, Some(script), false),
        };
        let story = super::create_story_director_with_slot(
            self.app.clone(),
            &self.asset_path,
            self.game,
            #[cfg(feature = "agent")]
            None,
            slot,
            music,
            script,
            title_fade_complete,
            self.texture_cache.clone(),
        )?;
        if let Some(seconds) = self.title_water_time.get() {
            story
                .inner::<super::Pal5StoryDirector>()
                .set_title_water_time(seconds);
        }
        Some(story)
    }
}

impl IDirectorImpl for Pal5TransitionDirector {
    fn activate(&self) {}

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        if let Some(seconds) = self.title_water_time.get() {
            self.title_water_time.set(Some(seconds + delta_sec));
        }
        if !self.painted.get() || self.failed.get() {
            return None;
        }
        let story = self.build_story();
        if story.is_none() {
            self.failed.set(true);
            log::error!("PAL5: transition failed to build the story director");
        }
        story
    }

    fn deactivate(&self) {
        if let Some(
            TransitionAction::NewGame(Some(music)) | TransitionAction::Dlc(_, Some(music)),
        ) = self.action.borrow_mut().as_mut()
        {
            music.stop();
        }
        self.app
            .engine()
            .borrow()
            .ui_manager()
            .ui()
            .set_mouse_cursor(Some(imgui::MouseCursor::Arrow));
    }
}

impl IUiLayerImpl for Pal5TransitionDirector {
    fn render(&self, ui: ComRc<IUiHost>, _delta_sec: f32) {
        if let Some(
            TransitionAction::NewGame(Some(music)) | TransitionAction::Dlc(_, Some(music)),
        ) = self.action.borrow_mut().as_mut()
        {
            music.update();
        }
        ui.begin_window_fullscreen("##pal5_transition", 128);
        let x = ui.display_size_x() as f32 * 0.5 - 60.0;
        let y = ui.display_size_y() as f32 * 0.5;
        if matches!(
            *self.action.borrow(),
            Some(TransitionAction::PrequelNewGame)
        ) {
            ui.fill_rect(
                0.0,
                0.0,
                ui.display_size_x() as f32,
                ui.display_size_y() as f32,
                0.0,
                0.0,
                0.0,
                1.0,
            );
        } else {
            ui.text_at(x, y, 0.9, 0.9, 0.9, 1.0, "读取中...");
        }
        ui.end_window_fullscreen();
        self.app
            .engine()
            .borrow()
            .ui_manager()
            .ui()
            .set_mouse_cursor(None);
        self.painted.set(true);
    }
}
