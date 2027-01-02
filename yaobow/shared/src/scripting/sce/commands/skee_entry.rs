use crate::scripting::sce::{SceCommand, SceState};
use radiance::radiance::UiManager;

/// Native PAL3 `SKEE_Entry` (`0x436f40`, opcodes `107` and `129`):
/// stores `after_proc_id` in `0xdba254`, switches to state `11` (Skiing), and
/// queues a state-`11` wait task (`0x434ca0(0xb)`) so the calling script blocks
/// until the skiing minigame finishes.
#[derive(Debug, Clone)]
pub struct SceCommandSkeeEntry {
    after_proc_id: i32,
    queued: bool,
}

impl SceCommandSkeeEntry {
    pub fn new(after_proc_id: i32) -> Self {
        Self {
            after_proc_id,
            queued: false,
        }
    }
}

impl SceCommand for SceCommandSkeeEntry {
    fn update(
        &mut self,
        _scene_manager: crosscom::ComRc<radiance::comdef::ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if !self.queued {
            self.queued = true;
            state.request_skiing_entry(self.after_proc_id);
            return false;
        }
        !state.is_skiing_active() && !state.has_pending_skiing_entry()
    }
}
