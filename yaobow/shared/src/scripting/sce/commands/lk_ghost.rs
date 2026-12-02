use crate::{
    GameType,
    openpal3::directors::SceneManagerExtensions,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandLkGhost {
    ghost: i32,
    error: Option<String>,
}

impl SceCommandLkGhost {
    pub fn new(ghost: i32) -> Self {
        Self { ghost, error: None }
    }
}

impl SceCommand for SceCommandLkGhost {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, scenes: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game() != GameType::PAL3 {
            return;
        }
        let model = if self.ghost == 0 { "105" } else { "106" };
        if !scenes
            .resolve_role_do(state, 2, |_, role| role.switch_idle_model(model))
            .unwrap_or(false)
        {
            self.error = Some(format!(
                "Cannot switch Long Kui to model {model}. Only idle model handoffs are supported."
            ));
        }
    }

    fn update(&mut self, _: ComRc<ISceneManager>, ui: &Ui, _: &mut SceState, _: f32) -> bool {
        if let Some(error) = &self.error {
            ui.window("PAL3 ghost form stopped")
                .size([480., 160.], imgui::Condition::FirstUseEver)
                .build(|| {
                    ui.text_wrapped(error);
                    ui.text_wrapped("Reload a save or restart. The story has not advanced.");
                });
            false
        } else {
            true
        }
    }
}
