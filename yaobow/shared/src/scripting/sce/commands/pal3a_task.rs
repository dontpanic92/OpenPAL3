use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandPal3aTask {
    pub id: String,
    pub finish: bool,
}

impl SceCommand for SceCommandPal3aTask {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let data = state.asset_mgr().stats_data();
        let Some(task) = self.id.trim().parse().ok().and_then(|id| data.task(id)) else {
            log::warn!("Unknown PAL3A journal task {:?}", self.id);
            return true;
        };
        let mut persistent = state.global_state_mut().persistent_state_mut();
        if self.finish {
            persistent.task_journal_mut().finish(task);
        } else {
            persistent.task_journal_mut().append(task);
        }
        true
    }
}
