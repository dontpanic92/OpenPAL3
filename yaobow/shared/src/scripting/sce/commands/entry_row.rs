use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandEntryRow {
    id: i32,
    proc_id: i32,
}

impl SceCommand for SceCommandEntryRow {
    fn blocks_script(&self) -> bool {
        false
    }

    fn loads_scene(&self) -> bool {
        false
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        state.request_row(self.id, self.proc_id);
        true
    }
}

impl SceCommandEntryRow {
    pub fn new(id: i32, proc_id: i32) -> Self {
        Self { id, proc_id }
    }
}
