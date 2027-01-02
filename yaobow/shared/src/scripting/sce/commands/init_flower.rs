use crate::{
    GameType,
    openpal3::{directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandInitFlower;

impl SceCommandInitFlower {
    fn apply(
        game: GameType,
        enabled: &mut bool,
        mut toggle: impl FnMut() -> Option<u8>,
    ) -> Option<u8> {
        if *enabled {
            return None;
        }
        let switched = toggle();
        if switched.is_some() || game == GameType::PAL3 {
            *enabled = true;
        }
        switched
    }
}

impl SceCommand for SceCommandInitFlower {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        let game = state.asset_mgr().game();
        if !game.is_pal3_family() {
            return true;
        }
        let scene = manager.scn_scene();
        let current = scene.as_ref().map(|scene| scene.inner::<ScnScene>());
        let mut enabled = current
            .and_then(ScnScene::type37_global_switch)
            .or_else(|| {
                state
                    .global_state()
                    .persistent_state()
                    .type37_global_switch()
            })
            .unwrap_or(true);
        let was_enabled = enabled;
        Self::apply(game, &mut enabled, || {
            if let Some(current) = current
                && current.name().eq_ignore_ascii_case("m16")
                && current.sub_name() == "4"
            {
                return current.toggle_flower_switch(22);
            }
            state
                .global_state_mut()
                .persistent_state_mut()
                .toggle_scene_switch("m16", "4", 22)
        });
        if !was_enabled && enabled {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_type37_global_switch(Some(true));
            if let Some(current) = current {
                current.set_type37_global_switch(Some(true));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flower_init_is_one_shot_and_preserves_native_missing_object_behavior() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let mut enabled = true;
            assert_eq!(
                SceCommandInitFlower::apply(game, &mut enabled, || panic!()),
                None
            );
            assert!(enabled);
            enabled = false;
            assert_eq!(
                SceCommandInitFlower::apply(game, &mut enabled, || Some(1)),
                Some(1)
            );
            assert!(enabled);
            assert_eq!(
                SceCommandInitFlower::apply(game, &mut enabled, || panic!()),
                None
            );
            enabled = false;
            assert_eq!(
                SceCommandInitFlower::apply(game, &mut enabled, || None),
                None
            );
            assert_eq!(enabled, game == GameType::PAL3);
        }
    }
}
