use std::cell::{Cell, RefCell};

use crosscom::ComRc;
use radiance::audio::AudioMemorySource;
use radiance::comdef::{
    IApplication, IApplicationExt, IDirector, IDirectorImpl, IUiHost, IUiLayerImpl,
};

use shared::GameType;

pub enum TransitionAction {
    NewGame(Option<Box<dyn AudioMemorySource>>),
    LoadSlot(i32),
    Dlc(u32, Option<Box<dyn AudioMemorySource>>),
}

pub struct Pal5TransitionDirector {
    app: ComRc<IApplication>,
    asset_path: String,
    game: GameType,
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
    ) -> Self {
        Self {
            app,
            asset_path: asset_path.to_string(),
            game,
            action: RefCell::new(Some(action)),
            painted: Cell::new(false),
            failed: Cell::new(false),
        }
    }

    fn build_story(&self) -> Option<ComRc<IDirector>> {
        let action = self.action.borrow_mut().take()?;
        match action {
            TransitionAction::NewGame(Some(music)) => super::create_story_director_with_music(
                self.app.clone(),
                &self.asset_path,
                self.game,
                music,
                #[cfg(feature = "agent")]
                None,
            ),
            TransitionAction::NewGame(None) => super::create_story_director(
                self.app.clone(),
                &self.asset_path,
                self.game,
                #[cfg(feature = "agent")]
                None,
            ),
            TransitionAction::LoadSlot(slot) => super::create_story_director_from_slot(
                self.app.clone(),
                &self.asset_path,
                self.game,
                slot,
                #[cfg(feature = "agent")]
                None,
            ),
            TransitionAction::Dlc(script, music) => super::create_story_director_with_slot(
                self.app.clone(),
                &self.asset_path,
                self.game,
                #[cfg(feature = "agent")]
                None,
                None,
                music,
                Some(script),
            ),
        }
    }
}

impl IDirectorImpl for Pal5TransitionDirector {
    fn activate(&self) {}

    fn update(&self, _delta_sec: f32) -> Option<ComRc<IDirector>> {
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
        ui.text_at(x, y, 0.9, 0.9, 0.9, 1.0, "读取中...");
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
