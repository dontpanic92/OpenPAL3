//! Host-side COM bridge exposing SWD5/SWDHC `GUI/*.txt` layouts,
//! sprites, gameplay state, save-slot summaries, and UI actions to p7
//! scripts (`yaobow/yaobow/scripts/openswd5/*.p7`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::raw::c_int;
use std::rc::Rc;

use crosscom::ComRc;
use fileformats::swd5::gui::GuiLayout;
use radiance_scripting::comdef::services::ISprite;
use radiance_scripting::services::sprite::SpriteUploader;

use crate::openswd5::comdef::{
    ISwd5UiHost, ISwd5UiHostImpl, ISwd5UiLayout, ISwd5UiLayoutImpl,
};
use crate::openswd5::save::{SWD5_SAVE_SLOT_COUNT, SaveSlotSummary, list_slots};
use crate::openswd5::scripting::SWD5Context;
use crate::openswd5::system_ui::{SystemUiAction, SystemUiMode};

pub struct Swd5UiLayout {
    layout: GuiLayout,
}

ComObject_Swd5UiLayout!(super::Swd5UiLayout);

impl Swd5UiLayout {
    pub fn create(layout: GuiLayout) -> ComRc<ISwd5UiLayout> {
        ComRc::from_object(Self { layout })
    }
}

impl ISwd5UiLayoutImpl for Swd5UiLayout {
    fn has_widget(&self, name: &str) -> bool {
        self.layout.get(name).is_some()
    }

    fn widget_x(&self, name: &str) -> f32 {
        self.layout.abs_rect(name).map(|r| r[0]).unwrap_or(0.0)
    }

    fn widget_y(&self, name: &str) -> f32 {
        self.layout.abs_rect(name).map(|r| r[1]).unwrap_or(0.0)
    }

    fn widget_w(&self, name: &str) -> f32 {
        self.layout.abs_rect(name).map(|r| r[2]).unwrap_or(0.0)
    }

    fn widget_h(&self, name: &str) -> f32 {
        self.layout.abs_rect(name).map(|r| r[3]).unwrap_or(0.0)
    }

    fn widget_image_normal(&self, name: &str) -> c_int {
        self.layout
            .get(name)
            .map(|w| if w.bar_image > 0 { w.bar_image } else { w.image_normal })
            .unwrap_or(-1) as c_int
    }

    fn widget_image_hover(&self, name: &str) -> c_int {
        self.layout
            .get(name)
            .map(|w| w.image_hover)
            .unwrap_or(-1) as c_int
    }

    fn widget_image_press(&self, name: &str) -> c_int {
        self.layout
            .get(name)
            .map(|w| w.image_press)
            .unwrap_or(-1) as c_int
    }

    fn widget_image_null(&self, name: &str) -> c_int {
        self.layout
            .get(name)
            .map(|w| w.image_disabled)
            .unwrap_or(-1) as c_int
    }
}

pub struct Swd5UiHost {
    context: Rc<RefCell<SWD5Context>>,
    uploader: Option<SpriteUploader>,
    layouts: RefCell<HashMap<String, Option<ComRc<ISwd5UiLayout>>>>,
    sprites: RefCell<HashMap<i32, Option<ComRc<ISprite>>>>,
    save_slots: RefCell<Vec<Option<SaveSlotSummary>>>,
    pending_action: RefCell<SystemUiAction>,
    pending_toast: RefCell<Option<String>>,
    scratch: RefCell<String>,
}

ComObject_Swd5UiHost!(super::Swd5UiHost);

impl Swd5UiHost {
    pub fn create(
        context: Rc<RefCell<SWD5Context>>,
        uploader: Option<SpriteUploader>,
    ) -> ComRc<ISwd5UiHost> {
        let slots = {
            let ctx = context.borrow();
            list_slots(ctx.asset_loader().game().app_name())
        };
        ComRc::from_object(Self {
            context,
            uploader,
            layouts: RefCell::new(HashMap::new()),
            sprites: RefCell::new(HashMap::new()),
            save_slots: RefCell::new(slots),
            pending_action: RefCell::new(SystemUiAction::None),
            pending_toast: RefCell::new(None),
            scratch: RefCell::new(String::new()),
        })
    }

    fn stash(&self, s: String) -> &str {
        *self.scratch.borrow_mut() = s;
        // The COM adapter copies this string before the next accessor call.
        unsafe { (*self.scratch.as_ptr()).as_str() }
    }

    pub fn take_action(&self) -> SystemUiAction {
        let mut slot = self.pending_action.borrow_mut();
        std::mem::replace(&mut *slot, SystemUiAction::None)
    }

    pub fn push_toast(&self, msg: String) {
        *self.pending_toast.borrow_mut() = Some(msg);
    }

    pub fn refresh_slots_now(&self) {
        let app_name = self.context.borrow().asset_loader().game().app_name();
        *self.save_slots.borrow_mut() = list_slots(app_name);
    }
}

impl ISwd5UiHostImpl for Swd5UiHost {
    fn load_layout(&self, filename: &str) -> Option<ComRc<ISwd5UiLayout>> {
        if let Some(cached) = self.layouts.borrow().get(filename) {
            return cached.clone();
        }
        let loaded = self
            .context
            .borrow()
            .asset_loader()
            .load_gui_layout(filename)
            .ok()
            .map(Swd5UiLayout::create);
        self.layouts
            .borrow_mut()
            .insert(filename.to_string(), loaded.clone());
        loaded
    }

    fn load_sprite(&self, sprite_id: c_int) -> Option<ComRc<ISprite>> {
        let id = sprite_id as i32;
        if id <= 0 {
            return None;
        }
        if let Some(cached) = self.sprites.borrow().get(&id) {
            return cached.clone();
        }
        let uploader = self.uploader.as_ref()?;
        let loaded = self
            .context
            .borrow()
            .asset_loader()
            .load_story_pic_rgba(id)
            .ok()
            .and_then(|img| {
                let (w, h) = img.dimensions();
                uploader.upload(img.into_raw(), w, h)
            });
        self.sprites.borrow_mut().insert(id, loaded.clone());
        loaded
    }

    fn ui_mode(&self) -> c_int {
        match self.context.borrow().system_ui_mode() {
            SystemUiMode::StartMenu => 0,
            SystemUiMode::InGame => 1,
            SystemUiMode::MainMenu => 2,
        }
    }

    fn set_ui_mode(&self, mode: c_int) {
        let mapped = match mode {
            0 => SystemUiMode::StartMenu,
            2 => SystemUiMode::MainMenu,
            _ => SystemUiMode::InGame,
        };
        self.context.borrow_mut().set_system_ui_mode(mapped);
    }

    fn is_movie_playing(&self) -> bool {
        self.context.borrow().is_movie_playing()
    }

    fn is_free_roam_hud_visible(&self) -> bool {
        let ctx = self.context.borrow();
        ctx.system_ui_mode() == SystemUiMode::InGame
            && !ctx.is_movie_playing()
            && !ctx.is_dialog_or_map_blocking_hud()
    }

    fn current_map_id(&self) -> c_int {
        self.context.borrow().current_map_id() as c_int
    }

    fn map_name(&self, map_id: c_int) -> &str {
        let s = self
            .context
            .borrow()
            .asset_loader()
            .map_name(map_id as i32)
            .map(str::to_string)
            .unwrap_or_default();
        self.stash(s)
    }

    fn gold(&self) -> c_int {
        self.context.borrow().gold() as c_int
    }

    fn fight_team_count(&self) -> c_int {
        self.context.borrow().fight_team().len() as c_int
    }

    fn fight_team_role(&self, index: c_int) -> c_int {
        self.context
            .borrow()
            .fight_team()
            .get(index as usize)
            .copied()
            .unwrap_or(0) as c_int
    }

    fn role_name(&self, role_id: c_int) -> &str {
        let s = self
            .context
            .borrow()
            .asset_loader()
            .load_role_name(role_id as i32)
            .unwrap_or_default();
        self.stash(s)
    }

    fn leader_x(&self) -> f32 {
        self.context.borrow().leader_xz_yaw().0
    }

    fn leader_z(&self) -> f32 {
        self.context.borrow().leader_xz_yaw().1
    }

    fn leader_yaw(&self) -> f32 {
        self.context.borrow().leader_xz_yaw().2
    }

    fn set_volumes(&self, music: f32, sound: f32) {
        self.context.borrow_mut().set_audio_volumes(music, sound);
    }

    fn refresh_save_slots(&self) {
        self.refresh_slots_now();
    }

    fn save_slot_count(&self) -> c_int {
        SWD5_SAVE_SLOT_COUNT as c_int
    }

    fn save_slot_occupied(&self, slot: c_int) -> bool {
        if slot < 1 {
            return false;
        }
        self.save_slots
            .borrow()
            .get((slot - 1) as usize)
            .and_then(|s| s.as_ref())
            .is_some()
    }

    fn save_slot_map_name(&self, slot: c_int) -> &str {
        if slot < 1 {
            return "";
        }
        let s = self
            .save_slots
            .borrow()
            .get((slot - 1) as usize)
            .and_then(|s| s.as_ref())
            .map(|s| s.map_name.clone())
            .unwrap_or_default();
        self.stash(s)
    }

    fn save_slot_play_time(&self, slot: c_int) -> &str {
        if slot < 1 {
            return "";
        }
        let s = self
            .save_slots
            .borrow()
            .get((slot - 1) as usize)
            .and_then(|s| s.as_ref())
            .map(|s| {
                let hrs = s.play_seconds / 3600;
                let mins = (s.play_seconds % 3600) / 60;
                let secs = s.play_seconds % 60;
                format!("{hrs:02}:{mins:02}:{secs:02}")
            })
            .unwrap_or_default();
        self.stash(s)
    }

    fn save_slot_team_count(&self, slot: c_int) -> c_int {
        if slot < 1 {
            return 0;
        }
        self.save_slots
            .borrow()
            .get((slot - 1) as usize)
            .and_then(|s| s.as_ref())
            .map(|s| s.fight_team.len() as c_int)
            .unwrap_or(0)
    }

    fn save_slot_team_role(&self, slot: c_int, index: c_int) -> c_int {
        if slot < 1 || index < 0 {
            return 0;
        }
        self.save_slots
            .borrow()
            .get((slot - 1) as usize)
            .and_then(|s| s.as_ref())
            .and_then(|s| s.fight_team.get(index as usize).copied())
            .unwrap_or(0) as c_int
    }

    fn request_new_game(&self) {
        *self.pending_action.borrow_mut() = SystemUiAction::StartNewGame;
    }

    fn request_play_movie(&self, movie_id: c_int) {
        *self.pending_action.borrow_mut() = SystemUiAction::PlayMovie(movie_id.max(0) as u32);
    }

    fn request_save_slot(&self, slot: c_int) {
        if slot >= 1 {
            *self.pending_action.borrow_mut() = SystemUiAction::SaveGame(slot as usize);
        }
    }

    fn request_load_slot(&self, slot: c_int) {
        if slot >= 1 {
            *self.pending_action.borrow_mut() = SystemUiAction::LoadGame(slot as usize);
        }
    }

    fn request_return_to_title(&self) {
        *self.pending_action.borrow_mut() = SystemUiAction::ReturnToTitle;
    }

    fn request_exit_app(&self) {
        *self.pending_action.borrow_mut() = SystemUiAction::ExitApp;
    }

    fn take_status_toast(&self) -> &str {
        let s = self.pending_toast.borrow_mut().take().unwrap_or_default();
        self.stash(s)
    }
}
