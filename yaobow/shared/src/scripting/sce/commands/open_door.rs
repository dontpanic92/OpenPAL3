use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::{IEntity, ISceneManager};

#[derive(Clone)]
pub(crate) struct SceCommandOpenDoor {
    id: i32,
    entity: Option<ComRc<IEntity>>,
}

impl std::fmt::Debug for SceCommandOpenDoor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SceCommandOpenDoor")
            .field("id", &self.id)
            .field("attached", &self.entity.is_some())
            .finish()
    }
}

impl SceCommandOpenDoor {
    pub(crate) fn new(id: i32) -> Self {
        Self { id, entity: None }
    }
}

impl SceCommand for SceCommandOpenDoor {
    fn initialize(&mut self, manager: ComRc<ISceneManager>, state: &mut SceState) {
        if !state.asset_mgr().game().is_pal3_family() {
            return;
        }
        let Some(scene) = manager.scn_scene() else {
            return;
        };
        let Some((entity, animated, sound)) = scene.inner::<ScnScene>().open_door(self.id) else {
            return;
        };
        if let Some(sound) = sound
            && let Err(error) = state.global_state_mut().play_sound_with_count(&sound, 1)
        {
            log::warn!("PAL3 OpenDoor sound {sound}: {error}");
        }
        if animated {
            self.entity = Some(entity);
        }
    }

    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        let Some(entity) = &self.entity else {
            return true;
        };
        if state.fast_forward() {
            ScnScene::finish_door_animation(entity);
        }
        ScnScene::door_animation_finished(entity)
    }
}
