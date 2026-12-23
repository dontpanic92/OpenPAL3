use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::{
    comdef::{IEntityExt, ISceneManager},
    math::Vec3,
};

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandProtagonistSmoke(pub bool);

impl SceCommand for SceCommandProtagonistSmoke {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _: &Ui,
        _: &mut SceState,
        _: f32,
    ) -> bool {
        #[cfg(not(vita))]
        if let Some(scene) = _scene_manager.scn_scene() {
            if let Err(error) = scene
                .inner::<crate::openpal3::scene::ScnScene>()
                .set_protagonist_smoke(self.0)
            {
                log::warn!("Cannot start protagonist smoke: {error}");
            }
        } else {
            log::warn!("Cannot change protagonist smoke without a field scene");
        }
        #[cfg(vita)]
        if self.0 {
            log::warn!("Protagonist smoke is not supported on Vita");
        }
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandPaperSpirit {
    pub mode: ScalarOperand,
    pub slot: ScalarOperand,
}

impl SceCommand for SceCommandPaperSpirit {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _: &Ui,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let persistent = state.global_state().persistent_state();
        let scalar = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => state.context().get_local(var),
        };
        if let (Some(mode), Some(slot)) = (scalar(self.mode), scalar(self.slot)) {
            if let Some(scene) = scene_manager.scn_scene() {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .set_paper_spirit(mode, slot);
            }
        } else {
            log::warn!("SCE 164: unresolved paper-spirit operands: {:?}", self);
        }
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandSkyEffect {
    pub args: [ScalarOperand; 7],
    pub name: String,
}

impl SceCommand for SceCommandSkyEffect {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _: &Ui,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let persistent = state.global_state().persistent_state();
        let scalar = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => state.context().get_local(var),
        };
        let [
            Some(phase),
            Some(interval),
            Some(fps),
            Some(scale),
            Some(v),
            Some(u),
            Some(face),
        ] = self.args.map(scalar)
        else {
            log::warn!("SCE 167: unresolved sky effect operands: {self:?}");
            return true;
        };
        #[cfg(not(vita))]
        if let Some(scene) = scene_manager.scn_scene() {
            use crate::openpal3::scene::{ScnScene, SkyEffectSpec};
            let float = |value| f32::from_bits(value as u32);
            let effect = SkyEffectSpec {
                phase: float(phase),
                interval: float(interval),
                fps: float(fps),
                scale: float(scale),
                v: float(v),
                u: float(u),
                face,
            };
            if let Err(error) = scene.inner::<ScnScene>().add_sky_effect(&self.name, effect) {
                log::warn!("SCE 167: cannot start sky effect {}: {error:#}", self.name);
            }
        }
        #[cfg(vita)]
        log::warn!("SCE 167: sky effects are not supported on Vita");
        true
    }
}

#[derive(Debug, Clone)]
pub enum SceCommandSceneEffect {
    Position(Vec3),
    Role(i32),
    Spawn(i32),
    Load(i32),
}

impl SceCommandSceneEffect {
    pub fn position(x: f32, y: f32, z: f32) -> Self {
        Self::Position(Vec3::new(x, y, z))
    }

    pub fn role(role: i32) -> Self {
        Self::Role(role)
    }

    pub fn spawn(effect: i32) -> Self {
        Self::Spawn(effect)
    }

    pub fn load(effect: i32) -> Self {
        Self::Load(effect)
    }
}

impl SceCommand for SceCommandSceneEffect {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if !state.asset_mgr().game().is_pal3_family() {
            return true;
        }
        match *self {
            Self::Position(position) => state.pal3_effect_position = position,
            Self::Role(role) => {
                if let Some(entity) = scene_manager.get_resolved_role(state, i32::from(role as u16))
                    && RoleController::get_role_controller(entity.clone()).is_some()
                {
                    let mut position = entity.transform().borrow().position();
                    position.y += 2.;
                    state.pal3_effect_position = position;
                }
            }
            Self::Spawn(effect) => {
                #[cfg(not(vita))]
                if let Some(scene) = scene_manager.scn_scene() {
                    scene
                        .inner::<crate::openpal3::scene::ScnScene>()
                        .queue_scene_effect(state.pal3_effect_position, effect);
                }
                #[cfg(vita)]
                let _ = effect;
            }
            Self::Load(effect) => {
                #[cfg(not(vita))]
                if let Some(scene) = scene_manager.scn_scene() {
                    scene
                        .inner::<crate::openpal3::scene::ScnScene>()
                        .preload_scene_effect(effect);
                }
                #[cfg(vita)]
                let _ = effect;
            }
        }
        true
    }
}
