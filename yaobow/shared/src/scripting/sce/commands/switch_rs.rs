use crate::{
    GameType,
    openpal3::comdef::IPal3StatusRenderer,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use super::{ScalarOperand, SceCommandSwitch2Menu};

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandSwitchRs(pub(crate) ScalarOperand);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwitchAction {
    Adventure,
    Menu,
    WorldMap,
    Unsupported,
}

fn action(game: GameType, mode: i32) -> SwitchAction {
    if mode == 0 {
        SwitchAction::Adventure
    } else if (game == GameType::PAL3 && mode == 4) || (game == GameType::PAL3A && mode == 3) {
        SwitchAction::Menu
    } else if game.is_pal3_family() && mode == 13 {
        SwitchAction::WorldMap
    } else {
        SwitchAction::Unsupported
    }
}

impl SceCommandSwitchRs {
    pub(crate) fn apply(renderer: &ComRc<IPal3StatusRenderer>, game: GameType, mode: i32) -> bool {
        match action(game, mode) {
            SwitchAction::Adventure => {
                if renderer.is_menu_open() {
                    renderer.set_menu_open(false);
                }
                true
            }
            SwitchAction::Menu => {
                SceCommandSwitch2Menu::open(renderer);
                true
            }
            SwitchAction::WorldMap | SwitchAction::Unsupported => false,
        }
    }
}

impl SceCommand for SceCommandSwitchRs {
    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, state: &mut SceState, _: f32) -> bool {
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
        if action(game, mode) == SwitchAction::WorldMap {
            state.open_world_map();
            return true;
        }
        if action(game, mode) == SwitchAction::Adventure {
            state.close_world_map();
        }
        if action(game, mode) == SwitchAction::Menu {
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
        assert_eq!(action(GameType::PAL3, 3), SwitchAction::Unsupported);
        assert_eq!(action(GameType::PAL3A, 4), SwitchAction::Unsupported);
    }
}
