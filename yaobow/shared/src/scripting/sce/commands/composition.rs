use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandEncampEntry {
    operand: i32,
    requested: bool,
}

impl SceCommandEncampEntry {
    pub(crate) fn new(operand: i32) -> Self { Self { operand, requested: false } }
}

impl SceCommand for SceCommandEncampEntry {
    fn blocks_script(&self) -> bool { true }
    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, state: &mut SceState, _: f32) -> bool {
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
}

impl SceCommandSpecifyCompos {
    pub(crate) fn new(operand: i32) -> Self {
        Self { operand, started: false, selected: -1 }
    }
}

fn composition_category(id: i32) -> Option<i32> {
    match id {
        0x183a => Some(0),
        0x183c => Some(1),
        0x183e => Some(4),
        0x1840 => Some(2),
        0x1842 => Some(3),
        0x184e => Some(5),
        0x184f => Some(6),
        0x1855 => Some(7),
        _ => None,
    }
}

impl SceCommand for SceCommandSpecifyCompos {
    fn blocks_script(&self) -> bool { true }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, state: &mut SceState, _: f32) -> bool {
        if composition_category(self.operand).is_none() {
            log::warn!("Specify_Compos: unknown PAL3 composition operand {}", self.operand);
            return true;
        }
        if !self.started {
            self.started = true;
            state.global_state_mut().set_adv_input_enabled(false);
            state.start_composition(self.operand);
        }
        let roles = state.global_state().persistent_state().party().members()
            .fold(0, |mask, role| mask | (1 << role));
        if roles == 0 { state.finish_composition(); return true; }
        let keys = state.input();
        let down = keys.get_key_state(radiance::input::Key::Down).pressed();
        let up = keys.get_key_state(radiance::input::Key::Up).pressed();
        let confirm = keys.get_key_state(radiance::input::Key::Enter).pressed()
            || keys.get_key_state(radiance::input::Key::Space).pressed();
        let cancel = keys.get_key_state(radiance::input::Key::Escape).pressed();
        drop(keys);
        if cancel { state.finish_composition(); return true; }
        if self.selected < 0 || roles & (1 << self.selected) == 0 {
            self.selected = (0..5).find(|&i| roles & (1 << i) != 0).unwrap();
        } else if down || up {
            for step in 1..=5 {
                let role = (self.selected + if down { step } else { 5 - step }) % 5;
                if roles & (1 << role) != 0 { self.selected = role; break; }
            }
        }
        let text = state.composition_prompt().unwrap_or_default();
        let choice = state.render_composition(&text, roles, self.selected);
        if choice == -2 { state.finish_composition(); return true; }
        let role = if choice >= 0 { choice } else if confirm { self.selected } else { -1 };
        if role < 0 { return false; }
        if state.choose_composition(self.operand, role) {
            state.finish_composition();
            return true;
        }
        state.show_mechanism_notice("技能已满，无法增加".into());
        false
    }
}

pub(crate) fn select_composition(state: &mut SceState, operand: i32, role: i32) -> bool {
    let Some(category) = composition_category(operand) else { return false };
    let mut persistent = state.global_state_mut().persistent_state_mut();
    if !persistent.party().contains(role)
        || (0..8).filter(|&i| persistent.composition_skill(role, i)).count() >= 6
    {
        return false;
    }
    persistent.set_composition_skill(role, category)
}

pub(crate) fn composition_result(state: &SceState, operand: i32, role: i32) -> Option<String> {
    composition_category(operand)?;
    let data = state.asset_mgr().stats_data();
    let item = data.item(operand as u32)?;
    let role = ["景天", "雪见", "龙葵", "紫萱", "长卿"].get(usize::try_from(role).ok()?)?;
    Some(format!("{role}习得{item}", item = item.name))
}

pub(crate) fn composition_notice(state: &SceState, operand: i32) -> Option<String> {
    composition_category(operand)?;
    let data = state.asset_mgr().stats_data();
    let name = data.item(operand as u32)?.name.clone();
    Some(format!("请选择由谁来学习{}合成术", name))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(vfs.open(format!("/basedata/basedata/{path}")).is_ok(), "{path}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_composition_operands_resolve_to_native_items() {
        use common::store_ext::StoreExt2;
        use crate::openpal3::loaders::stats::StatsData;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = StatsData::load_for_game(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb").unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini").unwrap(),
            crate::GameType::PAL3,
        ).unwrap();
        for operand in [0x183a, 0x183c, 0x183e, 0x1840, 0x1842, 0x184e, 0x184f, 0x1855] {
            assert!(data.item(operand).is_some(), "{operand:x}");
        }
    }

    #[test]
    fn native_composition_categories_match_original_operand_table() {
        assert_eq!(composition_category(0x183a), Some(0));
        assert_eq!(composition_category(0x183c), Some(1));
        assert_eq!(composition_category(0x183e), Some(4));
        assert_eq!(composition_category(0x1840), Some(2));
        assert_eq!(composition_category(0x1842), Some(3));
        assert_eq!(composition_category(0x184e), Some(5));
        assert_eq!(composition_category(0x184f), Some(6));
        assert_eq!(composition_category(0x1855), Some(7));
        assert_eq!(composition_category(0), None);
    }
}
