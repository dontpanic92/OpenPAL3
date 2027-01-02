use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandNote {
    text: String,
}

impl SceCommandNote {
    pub(crate) fn new(text: String) -> Self {
        Self { text }
    }
}

impl SceCommand for SceCommandNote {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.show_mechanism_notice(self.text.clone());
        true
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SceCommandFieldNotice {
    text: String,
}

impl SceCommandFieldNotice {
    pub(crate) fn new(text: String) -> Self {
        Self { text }
    }
}

impl SceCommand for SceCommandFieldNotice {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.show_script_field_notice(std::mem::take(&mut self.text));
        true
    }
}
