use crate::{
    GameType,
    openpal3::comdef::IPal3StatusRenderer,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandSwitchRs(pub(crate) ScalarOperand);

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandKillFlyer {
    requested: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandAssistantEntry {
    mode: i32,
    operand: i32,
    path: Option<String>,
    requested: bool,
}

impl SceCommandAssistantEntry {
    pub(crate) fn new(mode: i32, operand: i32) -> Self {
        Self {
            mode,
            operand,
            path: None,
            requested: false,
        }
    }
    pub(crate) fn deal(path: String) -> Self {
        Self {
            mode: 2,
            operand: 0,
            path: Some(path),
            requested: false,
        }
    }
}

impl SceCommand for SceCommandAssistantEntry {
    fn blocks_script(&self) -> bool {
        true
    }
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if !self.requested {
            self.requested = true;
            if let Some(path) = &self.path {
                match super::deal::DealConfig::load(state.asset_mgr().vfs(), path) {
                    Ok(config) => state.set_deal_entry(config),
                    Err(error) => {
                        log::warn!("Cannot load PAL3 Deal {path}: {error:#}");
                        return true;
                    }
                }
            } else {
                state.set_assistant_entry(self.mode, self.operand);
            }
            return false;
        }
        !state.assistant_active(self.mode)
    }
}

impl SceCommandKillFlyer {
    pub(crate) fn new() -> Self {
        Self { requested: false }
    }
}

impl SceCommand for SceCommandKillFlyer {
    fn blocks_script(&self) -> bool {
        true
    }
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if !self.requested {
            self.requested = true;
            state.set_kill_flyer(true);
            return false;
        }
        state.kill_flyer().is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwitchAction {
    Adventure,
    Menu,
    Sword,
    Handbook,
    Appraisal,
    Skiing,
    Encampment,
    GameOver,
    WorldMap,
    Loading,
    NoScreen,
    Combat,
    KillFlyer,
    Smelting,
    Deal,
    HockShop,
    Row,
    GhostHunt,
    Unsupported,
}

fn action(game: GameType, mode: i32) -> SwitchAction {
    if mode == 0 {
        SwitchAction::Adventure
    } else if (game == GameType::PAL3 && mode == 4)
        || (game == GameType::PAL3A && matches!(mode, 3 | 4))
    {
        SwitchAction::Menu
    } else if game == GameType::PAL3 && mode == 5 {
        SwitchAction::Sword
    } else if game == GameType::PAL3 && mode == 8 {
        SwitchAction::Appraisal
    } else if game == GameType::PAL3 && mode == 11 {
        SwitchAction::Skiing
    } else if game == GameType::PAL3 && mode == 10 {
        SwitchAction::Encampment
    } else if game == GameType::PAL3A && mode == 17 {
        SwitchAction::Handbook
    } else if game.is_pal3_family() && mode == 15 {
        SwitchAction::GameOver
    } else if game.is_pal3_family() && mode == 13 {
        SwitchAction::WorldMap
    } else if game.is_pal3_family() && mode == 14 {
        SwitchAction::Loading
    } else if (game == GameType::PAL3 && mode == 1)
        || (game == GameType::PAL3A && (mode == 1 || (7..=12).contains(&mode) || mode == 16))
    {
        SwitchAction::NoScreen
    } else if (game == GameType::PAL3 && mode == 6) || (game == GameType::PAL3A && mode == 5) {
        SwitchAction::Combat
    } else if game == GameType::PAL3A && mode == 6 {
        SwitchAction::GhostHunt
    } else if game == GameType::PAL3 && mode == 9 {
        SwitchAction::KillFlyer
    } else if game == GameType::PAL3 && mode == 3 {
        SwitchAction::Smelting
    } else if game.is_pal3_family() && mode == 2 {
        SwitchAction::Deal
    } else if game == GameType::PAL3 && mode == 7 {
        SwitchAction::HockShop
    } else if game == GameType::PAL3 && mode == 12 {
        SwitchAction::Row
    } else {
        SwitchAction::Unsupported
    }
}

impl SceCommandSwitchRs {
    pub(crate) fn apply(renderer: &ComRc<IPal3StatusRenderer>, game: GameType, mode: i32) -> bool {
        match action(game, mode) {
            SwitchAction::Adventure => {
                renderer.set_game_over(false);
                if renderer.is_menu_open() {
                    renderer.set_menu_open(false);
                }
                true
            }
            SwitchAction::Menu => {
                renderer.set_game_over(false);
                renderer.set_menu_page(0);
                true
            }
            SwitchAction::Sword => {
                renderer.set_game_over(false);
                renderer.set_menu_page(5);
                true
            }
            SwitchAction::Handbook => {
                renderer.set_game_over(false);
                renderer.set_menu_page(6);
                true
            }
            SwitchAction::GameOver => {
                renderer.set_game_over(true);
                true
            }
            SwitchAction::NoScreen | SwitchAction::Combat => true,
            SwitchAction::Appraisal
            | SwitchAction::Skiing
            | SwitchAction::Encampment
            | SwitchAction::WorldMap
            | SwitchAction::Loading
            | SwitchAction::KillFlyer
            | SwitchAction::Smelting
            | SwitchAction::Deal
            | SwitchAction::HockShop
            | SwitchAction::Row
            | SwitchAction::GhostHunt
            | SwitchAction::Unsupported => false,
        }
    }
}

impl SceCommand for SceCommandSwitchRs {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let game = state.asset_mgr().game();
        if !game.is_pal3_family() {
            return true;
        }
        let mode = match self.0 {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        if game == GameType::PAL3A {
            let renderer = state.status_renderer();
            let book_open = renderer
                .inner::<crate::openpal3::ui::Pal3StatusRenderer>()
                .justice_book_open();
            match action(game, mode) {
                SwitchAction::Handbook if !book_open => {
                    state.global_state_mut().start_justice_book_music();
                }
                SwitchAction::Handbook | SwitchAction::Unsupported => {}
                _ if book_open => {
                    renderer.set_menu_open(false);
                    state.global_state_mut().stop_justice_book_music();
                }
                _ => {}
            }
        }
        state.set_smelting(action(game, mode) == SwitchAction::Smelting);
        state.set_deal(action(game, mode) == SwitchAction::Deal);
        state.set_hockshop(action(game, mode) == SwitchAction::HockShop);
        if action(game, mode) != SwitchAction::KillFlyer {
            state.set_kill_flyer(false);
        }
        if action(game, mode) == SwitchAction::Loading {
            if !state.switch_loading() {
                state.render_loading(0., 0.);
            }
            state.set_switch_loading(true);
            return true;
        }
        state.set_switch_loading(false);
        if action(game, mode) == SwitchAction::Smelting {
            return true;
        }
        if action(game, mode) == SwitchAction::Deal {
            return true;
        }
        if action(game, mode) == SwitchAction::HockShop {
            return true;
        }
        if action(game, mode) == SwitchAction::Row {
            if !state.row_active() {
                state.request_row_screen();
            }
            return true;
        }
        if action(game, mode) == SwitchAction::GhostHunt {
            state.request_ghost_hunt_entry();
            return true;
        }
        if action(game, mode) == SwitchAction::KillFlyer {
            if state.kill_flyer().is_none() {
                state.set_kill_flyer(true);
            }
            return true;
        }
        if action(game, mode) == SwitchAction::Combat {
            state.close_world_map();
            return true;
        }
        if action(game, mode) == SwitchAction::WorldMap {
            state.open_world_map();
            return true;
        }
        if action(game, mode) == SwitchAction::Appraisal {
            if !state
                .global_state()
                .persistent_state()
                .appraisal_attempted()
            {
                state.request_appraisal_entry();
            }
            return true;
        }
        if action(game, mode) == SwitchAction::Skiing {
            if !state.is_skiing_active() && !state.has_pending_skiing_entry() {
                state.request_skiing_entry(0);
            }
            return true;
        }
        if action(game, mode) == SwitchAction::Encampment {
            state.request_encampment(0);
            return true;
        }
        if action(game, mode) == SwitchAction::Adventure {
            state.close_world_map();
        }
        if matches!(
            action(game, mode),
            SwitchAction::Menu
                | SwitchAction::Sword
                | SwitchAction::Handbook
                | SwitchAction::GameOver
        ) {
            state.close_world_map();
        }
        if !Self::apply(&state.status_renderer(), game, mode) {
            log::warn!("SwitchRS: unsupported PAL3-family mode {mode}");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_rs_maps_shared_adventure_and_title_specific_status_menu() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            assert_eq!(action(game, 0), SwitchAction::Adventure);
            assert_eq!(action(game, -1), SwitchAction::Unsupported);
            assert_eq!(action(game, 13), SwitchAction::WorldMap);
        }
        assert_eq!(action(GameType::PAL3, 4), SwitchAction::Menu);
        assert_eq!(action(GameType::PAL3A, 3), SwitchAction::Menu);
        assert_eq!(action(GameType::PAL3, 5), SwitchAction::Sword);
        assert_eq!(action(GameType::PAL3, 8), SwitchAction::Appraisal);
        assert_eq!(action(GameType::PAL3, 11), SwitchAction::Skiing);
        assert_eq!(action(GameType::PAL3, 10), SwitchAction::Encampment);
        assert_eq!(action(GameType::PAL3A, 10), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3, 14), SwitchAction::Loading);
        assert_eq!(action(GameType::PAL3A, 14), SwitchAction::Loading);
        assert_eq!(action(GameType::PAL3, 1), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3A, 1), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3, 6), SwitchAction::Combat);
        assert_eq!(action(GameType::PAL3A, 6), SwitchAction::GhostHunt);
        assert_eq!(action(GameType::PAL3, 9), SwitchAction::KillFlyer);
        assert_eq!(action(GameType::PAL3A, 9), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3, 3), SwitchAction::Smelting);
        assert_eq!(action(GameType::PAL3, 2), SwitchAction::Deal);
        assert_eq!(action(GameType::PAL3A, 2), SwitchAction::Deal);
        assert_eq!(action(GameType::PAL3, 7), SwitchAction::HockShop);
        assert_eq!(action(GameType::PAL3, 12), SwitchAction::Row);
        assert_eq!(action(GameType::PAL3A, 12), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3A, 7), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3, 15), SwitchAction::GameOver);
        assert_eq!(action(GameType::PAL3A, 4), SwitchAction::Menu);
        assert_eq!(action(GameType::PAL3A, 5), SwitchAction::Combat);
        assert_eq!(action(GameType::PAL3A, 8), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3A, 11), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3A, 16), SwitchAction::NoScreen);
        assert_eq!(action(GameType::PAL3A, 17), SwitchAction::Handbook);
        assert_eq!(action(GameType::PAL3, 17), SwitchAction::Unsupported);
        assert_eq!(action(GameType::PAL3A, 15), SwitchAction::GameOver);
    }
}
