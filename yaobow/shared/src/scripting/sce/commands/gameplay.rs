use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandAddSkill {
    role_id: i32,
    skill_id: i32,
}

impl SceCommandAddSkill {
    pub fn new(role_id: i32, skill_id: i32) -> Self {
        Self { role_id, skill_id }
    }
}

impl SceCommand for SceCommandAddSkill {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            if !state
                .global_state_mut()
                .persistent_state_mut()
                .magic_mut()
                .learn(self.role_id, self.skill_id as u32, &data)
            {
                log::warn!(
                    "AddSkill: unsupported PAL3 role/skill {}/{}",
                    self.role_id,
                    self.skill_id
                );
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandInTeam {
    role_id: i32,
    enabled: i32,
}

impl SceCommandInTeam {
    pub fn new(role_id: i32, enabled: i32) -> Self {
        Self { role_id, enabled }
    }
}

impl SceCommand for SceCommandInTeam {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let valid = state
                .global_state_mut()
                .persistent_state_mut()
                .party_mut()
                .set_in_team(self.role_id, self.enabled != 0);
            if !valid {
                log::warn!("InTeam: invalid PAL3 party role {}", self.role_id);
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandAddMoney {
    amount: i32,
}

#[derive(Debug, Clone)]
pub struct SceCommandFavorAdd {
    role_id: i32,
    amount: i32,
}

impl SceCommandFavorAdd {
    pub fn new(role_id: i32, amount: i32) -> Self {
        Self { role_id, amount }
    }
}

impl SceCommand for SceCommandFavorAdd {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            state
                .global_state_mut()
                .persistent_state_mut()
                .add_favor(self.role_id, self.amount);
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandGetFavor {
    variable: i16,
    role: ScalarOperand,
}

impl SceCommandGetFavor {
    pub(crate) fn new(variable: i16, role: ScalarOperand) -> Self {
        Self { variable, role }
    }
}

impl SceCommand for SceCommandGetFavor {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let role = match self.role {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        if !(0..=5).contains(&role) {
            log::warn!("GetFavor: invalid PAL3 favor index {role}");
        }
        let value = state.global_state().persistent_state().favor(role);
        if self.variable < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(self.variable, value);
        } else {
            state.context_mut().set_local(self.variable, value);
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandGetFavorite {
    variable: i16,
}

impl SceCommandGetFavorite {
    pub fn new(variable: i16) -> Self {
        Self { variable }
    }
}

impl SceCommand for SceCommandGetFavorite {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let value = state
            .global_state()
            .persistent_state()
            .favorite(state.asset_mgr().game());
        if self.variable < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(self.variable, value);
        } else {
            state.context_mut().set_local(self.variable, value);
        }
        true
    }
}

impl SceCommandAddMoney {
    pub fn new(amount: i32) -> Self {
        Self { amount }
    }
}

impl SceCommand for SceCommandAddMoney {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            state
                .global_state_mut()
                .persistent_state_mut()
                .add_money(self.amount);
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandFullRoleAtt {
    role_id: i32,
    attribute: i32,
}

impl SceCommandFullRoleAtt {
    pub fn new(role_id: i32, attribute: i32) -> Self {
        Self { role_id, attribute }
    }
}

impl SceCommand for SceCommandFullRoleAtt {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            if !state
                .global_state_mut()
                .persistent_state_mut()
                .restore_attribute(self.role_id, self.attribute, &data)
            {
                log::warn!(
                    "FullRoleAtt: invalid role/attribute {}/{}",
                    self.role_id,
                    self.attribute
                );
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandFullTeamAtt;

impl SceCommandFullTeamAtt {
    pub fn new() -> Self {
        Self
    }
}

impl SceCommand for SceCommandFullTeamAtt {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            state
                .global_state_mut()
                .persistent_state_mut()
                .restore_team_attributes(&data);
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandAverageLv {
    role_id: i32,
    offset: i32,
}

impl SceCommandAverageLv {
    pub fn new(role_id: i32, offset: i32) -> Self {
        Self { role_id, offset }
    }

    pub fn new_pal3a(role_id: i32) -> Self {
        Self { role_id, offset: 0 }
    }
}

impl SceCommand for SceCommandAverageLv {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            if !state
                .global_state_mut()
                .persistent_state_mut()
                .average_level(self.role_id, self.offset, &data)
            {
                log::warn!("AverageLv: invalid PAL3-family party role {}", self.role_id);
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandAddItem {
    item_id: i32,
    count: i32,
}

impl SceCommandAddItem {
    pub fn new(item_id: i32, count: i32) -> Self {
        Self { item_id, count }
    }
}

impl SceCommand for SceCommandAddItem {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            if !state.global_state_mut().persistent_state_mut().add_item(
                self.item_id,
                self.count,
                &data,
            ) {
                log::warn!("AddItem: unknown PAL3 item {}", self.item_id);
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandRemoveItem {
    item_id: i32,
}

impl SceCommandRemoveItem {
    pub fn new(item_id: i32) -> Self {
        Self { item_id }
    }
}

impl SceCommand for SceCommandRemoveItem {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let data = state.asset_mgr().stats_data();
            if !state
                .global_state_mut()
                .persistent_state_mut()
                .remove_item(self.item_id, &data)
            {
                log::warn!("RemoveItem: unknown PAL3 item {}", self.item_id);
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandGiveCloth {
    variable: Option<i16>,
}

impl SceCommandGiveCloth {
    pub fn new(variable: i16) -> Self {
        Self {
            variable: Some(variable),
        }
    }

    pub fn literal(_: i32) -> Self {
        Self { variable: None }
    }
}

impl SceCommand for SceCommandGiveCloth {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if !state.asset_mgr().game().is_pal3_family() {
            return true;
        }
        let data = state.asset_mgr().stats_data();
        let Some((index, name)) = state
            .global_state_mut()
            .persistent_state_mut()
            .give_cloth(&data)
        else {
            return true;
        };
        if let Some(variable) = self.variable {
            if variable < 0 {
                state
                    .global_state_mut()
                    .persistent_state_mut()
                    .set_global(variable, index);
            } else {
                state.context_mut().set_local(variable, index);
            }
        }
        state.show_mechanism_notice(format!("失去{name}"));
        if let Err(error) = state.global_state_mut().play_sound_with_count("wa007", 1) {
            log::warn!("GiveCloth: cannot play wa007: {error}");
        }
        true
    }
}
