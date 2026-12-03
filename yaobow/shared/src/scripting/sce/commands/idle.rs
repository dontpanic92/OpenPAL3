use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandIdle {
    idle_sec: f32,
    cur_sec: f32,
    native_pal3: bool,
    issued: bool,
}

impl SceCommand for SceCommandIdle {
    fn initialize(&mut self, _scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        self.native_pal3 = state.asset_mgr().game() == crate::GameType::PAL3;
    }

    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        _state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        self.advance(delta_sec)
    }
}

impl SceCommandIdle {
    pub fn new(idle_sec: f32) -> Self {
        Self {
            idle_sec,
            cur_sec: 0.,
            native_pal3: false,
            issued: false,
        }
    }

    fn advance(&mut self, delta_sec: f32) -> bool {
        if self.native_pal3 {
            // Native 4322c0 attaches on issue, then checks before each later update.
            if !self.issued {
                self.issued = true;
                return false;
            }
            if self.cur_sec >= self.idle_sec {
                return true;
            }
            self.cur_sec += delta_sec;
            false
        } else {
            self.cur_sec += delta_sec;
            self.cur_sec > self.idle_sec
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn native_idle_defers_issue_and_checks_before_updating() {
        for duration in [-0.125, 0.0, 0.125] {
            let mut idle = SceCommandIdle {
                native_pal3: true,
                ..SceCommandIdle::new(duration)
            };
            assert!(!idle.advance(10.0));
            assert_eq!(idle.cur_sec, 0.0);
            if duration > 0.0 {
                assert!(!idle.advance(0.125));
            }
            assert!(idle.advance(10.0));
            assert_eq!(idle.cur_sec, duration.max(0.0));
        }
    }

    #[test]
    fn legacy_idle_keeps_immediate_accumulation_and_strict_boundary() {
        let mut idle = SceCommandIdle::new(0.125);
        assert!(!idle.advance(0.125));
        assert!(!idle.advance(0.0));
        assert!(idle.advance(0.125));
        let mut zero = SceCommandIdle::new(0.0);
        assert!(!zero.advance(0.0));
        assert!(zero.advance(0.125));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_TASKS_ORACLE from local original executable"]
    fn original_idle_tasks_match_native_retirement() {
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        #[derive(Deserialize)]
        struct Case {
            delta: u32,
            frames: Vec<Frame>,
            dispatch: Vec<Command>,
        }
        #[derive(Deserialize)]
        struct Frame {
            frame: usize,
            task_count: usize,
        }
        #[derive(Deserialize)]
        struct Command {
            frame: usize,
            opcode: u16,
            value: u32,
        }

        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_TASKS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle.cases {
            let delta = f32::from_bits(case.delta);
            let mut active = Vec::<SceCommandIdle>::new();
            for frame in case.frames {
                active.retain_mut(|idle| !idle.advance(delta));
                for command in case
                    .dispatch
                    .iter()
                    .filter(|command| command.frame == frame.frame && command.opcode == 1)
                {
                    let mut idle = SceCommandIdle {
                        native_pal3: true,
                        ..SceCommandIdle::new(f32::from_bits(command.value))
                    };
                    assert!(!idle.advance(delta));
                    active.push(idle);
                }
                assert_eq!(active.len(), frame.task_count, "frame {}", frame.frame);
            }
            assert!(active.is_empty());
        }
    }
}
