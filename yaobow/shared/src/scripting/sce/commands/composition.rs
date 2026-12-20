use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandEncampEntry(pub(crate) i32);

impl SceCommand for SceCommandEncampEntry {
    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, _: &mut SceState, _: f32) -> bool {
        log::warn!("ENCAMP_Entry: PAL3 Encampment screen is not implemented (operand {})", self.0);
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandSpecifyCompos(pub(crate) i32);

fn composition_skill(id: i32) -> Option<u32> {
    match id {
        0x183a => Some(0x1839),
        0x183c => Some(0x183b),
        0x183e => Some(0x183d),
        0x1840 => Some(0x183f),
        0x1842 => Some(0x1841),
        0x184e => Some(0x184d),
        0x184f => Some(0x1850),
        0x1855 => Some(0x1854),
        _ => None,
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
    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, state: &mut SceState, _: f32) -> bool {
        if composition_category(self.0).is_none() {
            log::warn!("Specify_Compos: unknown PAL3 composition operand {}", self.0);
        } else {
            state.start_composition(self.0);
        }
        true
    }
}

pub(crate) fn select_composition(state: &mut SceState, operand: i32, role: i32) -> bool {
    let Some(category) = composition_category(operand) else { return false };
    let Some(skill) = composition_skill(operand) else { return false };
    let data = state.asset_mgr().stats_data();
    let mut persistent = state.global_state_mut().persistent_state_mut();
    if !persistent.party().contains(role) || (0..8).filter(|&i| persistent.composition_skill(role, i)).count() >= 6 {
        return false;
    }
    if !persistent.set_composition_skill(role, category) {
        return false;
    }
    if !persistent.magic_mut().learn(role, skill, &data) {
        log::warn!("Specify_Compos: unsupported PAL3 skill {skill} for role {role}");
    }
    true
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
