use crate::{
    openpal3::states::persistent_state::PersistentState,
    scripting::sce::{SceCommand, SceState, vm::SceProcContext},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandGetCombat {
    destination: ScalarOperand,
}

impl SceCommand for SceCommandGetCombat {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let result = state.global_state().story_battle().last_result();
        self.apply(
            result,
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

impl SceCommandGetCombat {
    pub fn new(var: i16) -> Self {
        Self::from_operand(ScalarOperand::Variable(var))
    }

    pub(crate) fn from_operand(destination: ScalarOperand) -> Self {
        Self { destination }
    }

    fn apply(
        &self,
        result: bool,
        local: Option<&mut SceProcContext>,
        persistent: &mut PersistentState,
    ) {
        if let ScalarOperand::Variable(var) = self.destination {
            if var < 0 {
                persistent.set_global(var, i32::from(result));
            } else if let Some(local) = local {
                local.set_local(var, i32::from(result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::lifecycle::{BattleOutcome, BattleReturn, BattleSettings, StoryBattleLifecycle},
        loaders::sce_loader::{SceFile, SceProc, SceProcHeader},
    };
    use crate::scripting::sce::SceCommandDebug;
    use crate::scripting::sce::commands::{SceCommandCombatBoss, SceCommandCombatSetting};
    use std::{collections::HashMap, rc::Rc};

    #[test]
    fn get_combat_defaults_false_and_writes_only_variable_destinations() {
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "combat".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "combat".into(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        let mut persistent = PersistentState::new("OpenPAL3".into());
        let lifecycle = StoryBattleLifecycle::default();
        assert_eq!(lifecycle.script_result(), None);
        assert!(!lifecycle.last_result());
        persistent.set_global(-1, 7);
        SceCommandGetCombat::new(-1).apply(
            lifecycle.last_result(),
            Some(&mut context),
            &mut persistent,
        );
        assert_eq!(persistent.get_global(-1), Some(0));
        SceCommandGetCombat::new(2).apply(true, Some(&mut context), &mut persistent);
        assert_eq!(context.get_local(2), Some(1));
        SceCommandGetCombat::from_operand(ScalarOperand::Literal(2)).apply(
            false,
            Some(&mut context),
            &mut persistent,
        );
        assert_eq!(context.get_local(2), Some(1));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_m25_scripted_phase_four_handoff_resumes_get_combat() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(crate::openpal3::loaders::sce_loader::sce_load_from_file(
            &vfs,
            "/scene/M25/m25.sce",
        ));
        let mut context = SceProcContext::new_from_id(sce.clone(), 1004);
        let inst = &sce.procs[&1004].inst;
        assert_eq!(&inst[1618..1622], &[131, 0, 0, 0]);
        assert_eq!(&inst[1645..1649], &[80, 0, 0, 0]);
        assert_eq!(&inst[1673..1679], &[132, 0, 1, 0, 0, 0]);
        let enemies = std::array::from_fn::<i32, 6, _>(|index| {
            i32::from_le_bytes(inst[1649 + index * 4..1653 + index * 4].try_into().unwrap())
        });
        assert_eq!(enemies, [738, 0, 0, 0, 0, 0]);
        assert!(
            SceCommandCombatBoss::new(
                enemies[0], enemies[1], enemies[2], enemies[3], enemies[4], enemies[5]
            )
            .blocks_script()
        );
        assert_eq!(
            SceCommandCombatSetting::not_game_over().debug(),
            "SceCommandCombatSetting(NotGameOver)"
        );
        let mut persistent = PersistentState::new("OpenPAL3".into());
        for (outcome, expected) in [
            (BattleOutcome::Victory, true),
            (BattleOutcome::Defeat, false),
        ] {
            let mut lifecycle = StoryBattleLifecycle::default();
            lifecycle
                .configure(BattleSettings {
                    game_over_enabled: false,
                    ..BattleSettings::default()
                })
                .unwrap();
            let id = lifecycle.request(enemies, true).unwrap();
            lifecycle.begin(id).unwrap();
            lifecycle.finish_presentation(id, outcome).unwrap();
            assert!(lifecycle.suspended());
            assert_eq!(
                lifecycle.settle(id, || Ok::<_, ()>(())).unwrap(),
                BattleReturn::ContinueStory {
                    restore_input: true
                }
            );
            assert!(lifecycle.suspended());
            assert_eq!(
                lifecycle.take_return(id).unwrap(),
                Some(BattleReturn::ContinueStory {
                    restore_input: true
                })
            );
            assert!(!lifecycle.suspended());
            SceCommandGetCombat::new(0).apply(
                lifecycle.last_result(),
                Some(&mut context),
                &mut persistent,
            );
            assert_eq!(context.get_local(0), Some(i32::from(expected)));
        }
    }
}
