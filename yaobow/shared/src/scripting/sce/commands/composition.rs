use crate::openpal3::{composition::recipe_index, states::persistent_state::PersistentState};
use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance::{comdef::ISceneManager, input::Key};

#[derive(Debug, Clone)]
pub(crate) struct SceCommandEncampEntry {
    operand: i32,
    requested: bool,
}

impl SceCommandEncampEntry {
    pub(crate) fn new(operand: i32) -> Self {
        Self {
            operand,
            requested: false,
        }
    }
}

impl SceCommand for SceCommandEncampEntry {
    fn blocks_script(&self) -> bool {
        true
    }
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if !self.requested {
            self.requested = true;
            state.request_encampment(self.operand);
            return false;
        }
        !state.encampment_pending() && !state.encampment_active()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandSpecifyCompos {
    operand: i32,
    started: bool,
    selected: i32,
    cap_notice_elapsed: Option<f32>,
}

impl SceCommandSpecifyCompos {
    pub(crate) fn new(operand: i32) -> Self {
        Self {
            operand,
            started: false,
            selected: -1,
            cap_notice_elapsed: None,
        }
    }

    fn advance_cap_notice(&mut self, dt: f32, acknowledge: bool) -> bool {
        let Some(elapsed) = &mut self.cap_notice_elapsed else {
            return false;
        };
        // The native style-3 dialog arms only after 600 ms (0x4a1b21).
        let ready = *elapsed > 0.6;
        *elapsed += dt.max(0.);
        ready && acknowledge
    }
}

impl SceCommand for SceCommandSpecifyCompos {
    fn blocks_script(&self) -> bool {
        true
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        dt: f32,
    ) -> bool {
        if recipe_index(self.operand).is_none() {
            log::warn!(
                "Specify_Compos: unknown PAL3 composition operand {}",
                self.operand
            );
            return true;
        }
        if !self.started {
            self.started = true;
            state.global_state_mut().set_adv_input_enabled(false);
            state.start_composition(self.operand);
        }
        let roles = state
            .global_state()
            .persistent_state()
            .party()
            .members()
            .fold(0, |mask, role| mask | (1 << role));
        let text = state.composition_prompt().unwrap_or_default();
        if self.cap_notice_elapsed.is_some() {
            let mouse = state.render_composition_cap_notice(&text, roles);
            let keyboard = {
                let keys = state.input();
                [
                    Key::Enter,
                    Key::Space,
                    Key::Escape,
                    Key::Tab,
                    Key::Up,
                    Key::Down,
                    Key::Left,
                    Key::Right,
                ]
                .into_iter()
                .any(|key| keys.get_key_state(key).pressed())
            };
            if self.advance_cap_notice(dt, mouse || keyboard) {
                state.finish_composition();
                return true;
            }
            return false;
        }
        if roles == 0 {
            state.finish_composition();
            return true;
        }
        let keys = state.input();
        let down = keys.get_key_state(Key::Down).pressed();
        let up = keys.get_key_state(Key::Up).pressed();
        let confirm =
            keys.get_key_state(Key::Enter).pressed() || keys.get_key_state(Key::Space).pressed();
        let cancel = keys.get_key_state(Key::Escape).pressed();
        drop(keys);
        if cancel {
            state.finish_composition();
            return true;
        }
        if self.selected < 0 || roles & (1 << self.selected) == 0 {
            self.selected = (0..5).find(|&i| roles & (1 << i) != 0).unwrap();
        } else if down || up {
            for step in 1..=5 {
                let role = (self.selected + if down { step } else { 5 - step }) % 5;
                if roles & (1 << role) != 0 {
                    self.selected = role;
                    break;
                }
            }
        }
        let choice = state.render_composition(&text, roles, self.selected);
        if choice == -2 {
            state.finish_composition();
            return true;
        }
        let role = if choice >= 0 {
            choice
        } else if confirm {
            self.selected
        } else {
            -1
        };
        if role < 0 {
            return false;
        }
        if state.choose_composition(self.operand, role) {
            state.finish_composition();
            return true;
        }
        self.cap_notice_elapsed = Some(0.);
        false
    }
}

pub(crate) fn select_composition(
    persistent: &mut PersistentState,
    operand: i32,
    role: i32,
) -> bool {
    let Some(category) = recipe_index(operand) else {
        return false;
    };
    if !persistent.party().contains(role)
        || (0..8)
            .filter(|&i| persistent.composition_skill(role, i))
            .count()
            >= 6
    {
        return false;
    }
    persistent.set_composition_skill(role, category)
}

pub(crate) fn composition_result(state: &SceState, operand: i32, role: i32) -> Option<String> {
    recipe_index(operand)?;
    let data = state.asset_mgr().stats_data();
    let item = data.item(operand as u32)?;
    let role = ["景天", "雪见", "龙葵", "紫萱", "长卿"].get(usize::try_from(role).ok()?)?;
    Some(format!("{role}习得{item}", item = item.name))
}

pub(crate) fn composition_notice(state: &SceState, operand: i32) -> Option<String> {
    recipe_index(operand)?;
    let data = state.asset_mgr().stats_data();
    let name = data.item(operand as u32)?.name.clone();
    Some(format!("请选择由谁来学习{}合成术", name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_cap_preserves_lessons_and_waits_for_a_fresh_acknowledgment() {
        let mut persistent = PersistentState::new(crate::GameType::PAL3.app_name().into());
        for category in 0..6 {
            assert!(persistent.set_composition_skill(0, category));
        }
        assert!(persistent.party().contains(0));
        assert!(!select_composition(&mut persistent, 6224, 0));
        assert!(!persistent.composition_skill(0, 6));
        assert!(!select_composition(&mut persistent, 6202, 0));

        let mut command = SceCommandSpecifyCompos::new(6224);
        command.cap_notice_elapsed = Some(0.);
        assert!(!command.advance_cap_notice(0.6, true));
        assert!(!command.advance_cap_notice(0.01, true));
        assert!(!command.advance_cap_notice(1., false));
        assert!(command.advance_cap_notice(0., true));
        assert!(!persistent.composition_skill(0, 6));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_encampment_scene_and_ui_assets_exist() {
        use mini_fs::StoreExt;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for path in [
            "SubGame/Encampment/Encamp_scene/Encamp_scene.lgt",
            "SubGame/Encampment/Encamp_scene/Encamp_scene.pol",
            "SubGame/Encampment/Encamp.rmk",
            "SubGame/Encampment/Remark.tga",
            "SubGame/Encampment/TurnTable.tga",
            "SubGame/Encampment/Pointer.tga",
            "SubGame/Encampment/EncampFlag/WZ07/WZ07.pol",
        ] {
            assert!(
                vfs.open(format!("/basedata/basedata/{path}")).is_ok(),
                "{path}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_composition_operands_resolve_to_native_items() {
        use crate::openpal3::loaders::stats::StatsData;
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = StatsData::load_for_game(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
            crate::GameType::PAL3,
        )
        .unwrap();
        for recipe in &crate::openpal3::composition::RECIPES {
            for id in std::iter::once(recipe.product)
                .chain(recipe.ingredients)
                .filter(|&id| id != 0)
            {
                assert!(data.item(id as u32).is_some(), "{id:x}");
            }
        }
    }

    #[test]
    fn native_composition_categories_match_original_operand_table() {
        assert_eq!(recipe_index(0x1840), Some(7));
        assert_eq!(recipe_index(0x1850), Some(6));
        assert_eq!(recipe_index(0x1856), Some(5));
        assert_eq!(recipe_index(0x184e), None);
        assert_eq!(recipe_index(0x1855), None);
    }
}
