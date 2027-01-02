use crate::GameType;
use crate::openpal3::{
    asset_manager::AssetManager,
    encampment::language_entry,
    states::{party::PartyState, persistent_state::PersistentState, stats::Resource},
};
use crate::scripting::sce::{SceCommand, SceState, vm::SceProcContext};
use anyhow::{Context, Result, anyhow, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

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
        _ui: &UiManager,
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

    fn apply(&self, party: &mut PartyState, assets: &AssetManager) -> Result<String> {
        const ROLE_KEYS: [&str; 5] = ["Jingtian", "Xuejian", "Longkui", "Zixuan", "Changqing"];
        const LANGUAGE_PATH: &str = "/basedata/basedata/datascript/lang.txt";
        let joined = self.enabled != 0;
        ensure!(
            party.set_in_team(self.role_id, joined),
            "invalid role {}",
            self.role_id
        );
        let role_key = ROLE_KEYS
            .get(self.role_id as usize)
            .context("missing role lookup key")?;
        let language = assets
            .vfs()
            .read_to_end_from_gbk(LANGUAGE_PATH)
            .map_err(|error| anyhow!("cannot read {LANGUAGE_PATH}: {error}"))?;
        let entry = |key| {
            language_entry(&language, key)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| anyhow!("missing language entry {key}"))
        };
        // PAL3A retains PAL3's lookup keys but localizes them to its own cast.
        let name = entry(role_key)?;
        let format_key = if joined { "AddTeam" } else { "RemoveTeam" };
        let (prefix, suffix) = entry(format_key)?
            .split_once("%s")
            .filter(|(prefix, suffix)| !prefix.contains('%') && !suffix.contains('%'))
            .with_context(|| format!("unsupported language format for {format_key}"))?;
        Ok(format!("{prefix}{name}{suffix}"))
    }
}

impl SceCommand for SceCommandInTeam {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let assets = state.asset_mgr().clone();
            let result = {
                let mut persistent = state.global_state_mut().persistent_state_mut();
                self.apply(persistent.party_mut(), &assets)
            };
            match result {
                Ok(text) => state.show_party_notice(text),
                Err(error) => log::warn!("InTeam role {}: {error:#}", self.role_id),
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandInTeamSilent {
    role: ScalarOperand,
    enabled: ScalarOperand,
}

impl SceCommandInTeamSilent {
    pub(crate) fn new(role: ScalarOperand, enabled: ScalarOperand) -> Self {
        Self { role, enabled }
    }

    fn apply(&self, local: impl Fn(i16) -> Option<i32>, persistent: &mut PersistentState) {
        let resolve = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => local(var),
        };
        let (Some(role), Some(enabled)) = (resolve(self.role), resolve(self.enabled)) else {
            log::warn!("SCE 193: unresolved party operand: {self:?}");
            return;
        };
        if !persistent.party_mut().set_in_team(role, enabled != 0) {
            log::warn!("SCE 193: invalid party role {role}");
        }
    }
}

impl SceCommand for SceCommandInTeamSilent {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        self.apply(
            |var| state.context.get_local(var),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

#[test]
fn pal3a_opcode_193_retains_removed_slot_and_rejoins_first_free_slot() {
    let mut persistent = PersistentState::new("OpenPAL3A".into());
    persistent.party_mut().set_in_team(1, true);
    persistent.party_mut().set_formation_slot(1, 5);
    SceCommandInTeamSilent::new(ScalarOperand::Literal(1), ScalarOperand::Literal(0))
        .apply(|_| None, &mut persistent);
    assert!(!persistent.party().contains(1));
    assert_eq!(persistent.party().formation_slot(1), Some(5));

    persistent.party_mut().set_in_team(2, true);
    persistent.set_global(-32767, -7);
    SceCommandInTeamSilent::new(ScalarOperand::Variable(2), ScalarOperand::Variable(-32767))
        .apply(|var| (var == 2).then_some(1), &mut persistent);
    assert!(persistent.party().contains(1));
    assert_eq!(persistent.party().formation_slot(1), Some(2));
    assert_eq!(persistent.party().formation_slot(2), Some(1));
}

#[cfg(test)]
fn check_shipped_in_team_notices(game: crate::GameType, asset_env: &str, names: [&str; 5]) {
    let vfs = packfs::init_virtual_fs(std::env::var(asset_env).unwrap(), None);
    let assets = AssetManager::new_for_game(
        std::rc::Rc::new(crate::openpal3::scene::mechanism_tests::UnusedFactory),
        std::rc::Rc::new(vfs),
        game,
    );
    for (role, name) in names.into_iter().enumerate() {
        let role = role as i32;
        let mut party = PartyState::default();
        if role == 0 {
            assert!(party.set_in_team(role, false));
        }
        assert_eq!(
            SceCommandInTeam::new(role, 1)
                .apply(&mut party, &assets)
                .unwrap(),
            format!("{name}加入队伍")
        );
        assert!(party.contains(role));
        assert_eq!(party.formation_slot(role), Some(1));
        assert!(party.set_formation_slot(role, 6));
        assert_eq!(
            SceCommandInTeam::new(role, -7)
                .apply(&mut party, &assets)
                .unwrap(),
            format!("{name}加入队伍")
        );
        assert!(party.contains(role));
        assert_eq!(party.formation_slot(role), Some(6));
        for _ in 0..2 {
            assert_eq!(
                SceCommandInTeam::new(role, 0)
                    .apply(&mut party, &assets)
                    .unwrap(),
                format!("{name}离开队伍")
            );
            assert!(!party.contains(role));
            assert_eq!(party.formation_slot(role), Some(6));
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_in_team_notices_use_retail_role_names() {
    check_shipped_in_team_notices(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        ["景天", "雪见", "龙葵", "紫萱", "长卿"],
    );
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_in_team_notices_use_retail_role_names() {
    check_shipped_in_team_notices(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        ["南宫煌", "温慧", "王蓬絮", "星璇", "雷元戈"],
    );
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
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let game = state.asset_mgr().game();
        if game.is_pal3_family() {
            let global = state.global_state_mut();
            global
                .persistent_state_mut()
                .add_favor(self.role_id, self.amount);
            if let Some(sound) = favor_change_sound(game, self.amount)
                && let Err(error) = global.play_sound_with_count(sound, 1)
            {
                log::warn!("Cannot play favor-change sound {sound}: {error}");
            }
        }
        true
    }
}

fn favor_change_sound(game: GameType, amount: i32) -> Option<&'static str> {
    // Retail PAL3 0x40eb10 and PAL3A 0x40d738 use the signed script delta.
    match (game, amount) {
        (GameType::PAL3, ..=-1) => Some("wa048"),
        (GameType::PAL3A, ..=-1) => Some("wa007"),
        (GameType::PAL3, 1..=3) | (GameType::PAL3A, 6..) => Some("wa008"),
        (GameType::PAL3 | GameType::PAL3A, 4..=5) => Some("wa009"),
        (GameType::PAL3, 6..) | (GameType::PAL3A, 1..=3) => Some("wa010"),
        _ => None,
    }
}

#[test]
fn scripted_favor_audio_uses_each_titles_signed_delta_bands() {
    let deltas = [i32::MIN, -1, 0, 1, 3, 4, 5, 6, i32::MAX];
    for (game, [loss, small, medium, large]) in [
        (GameType::PAL3, ["wa048", "wa008", "wa009", "wa010"]),
        (GameType::PAL3A, ["wa007", "wa010", "wa009", "wa008"]),
    ] {
        assert_eq!(
            deltas.map(|delta| favor_change_sound(game, delta)),
            [
                Some(loss),
                Some(loss),
                None,
                Some(small),
                Some(small),
                Some(medium),
                Some(medium),
                Some(large),
                Some(large)
            ]
        );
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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

#[derive(Debug, Clone)]
pub(crate) struct SceCommandGetLeastFavorite {
    variable: i16,
}

impl SceCommandGetLeastFavorite {
    pub(crate) fn new(variable: i16) -> Self {
        Self { variable }
    }

    fn apply(&self, local: Option<&mut SceProcContext>, persistent: &mut PersistentState) {
        let mut selected = 0;
        let mut lowest = 10_000;
        for role in [1, 2, 3, 5] {
            let favor = persistent.favor(role);
            if favor < lowest {
                selected = role;
                lowest = favor;
            }
        }

        if self.variable < 0 {
            persistent.set_global(self.variable, selected);
        } else if let Some(local) = local {
            local.set_local(self.variable, selected);
        } else {
            log::warn!(
                "GetLeastFavorite: no active procedure for local {}",
                self.variable
            );
        }
    }
}

impl SceCommand for SceCommandGetLeastFavorite {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

#[cfg(test)]
#[test]
fn least_favorite_uses_pal3_candidates_and_writes_only_the_destination() {
    use crate::openpal3::loaders::sce_loader::{SceFile, SceProc, SceProcHeader};
    use std::{collections::HashMap, rc::Rc};

    let sce = Rc::new(SceFile {
        proc_num: 1,
        proc_headers: vec![SceProcHeader {
            id: 1,
            offset: 0,
            name: "test".into(),
        }],
        procs: HashMap::from([(
            1,
            SceProc {
                id: 1,
                name: "test".into(),
                local_vars: vec![],
                inst: vec![],
            },
        )]),
    });
    let mut local = SceProcContext::new_from_id(sce, 1);
    let mut persistent = PersistentState::new("OpenPAL3".into());
    let local_query = SceCommandGetLeastFavorite::new(0);
    let global_query = SceCommandGetLeastFavorite::new(-32767);
    local.set_local(1, 123);
    persistent.set_global(-32767, 456);

    persistent.add_favor(4, i32::MIN);
    local_query.apply(Some(&mut local), &mut persistent);
    assert_eq!(local.get_local(0), Some(1));
    assert_eq!(persistent.get_global(-32767), Some(456));

    for role in [1, 2, 3, 5] {
        persistent.add_favor(role, 10_000);
    }
    local_query.apply(Some(&mut local), &mut persistent);
    assert_eq!(local.get_local(0), Some(0));
    persistent.add_favor(5, -1);
    global_query.apply(Some(&mut local), &mut persistent);
    assert_eq!(persistent.get_global(-32767), Some(5));
    assert_eq!(local.get_local(0), Some(0));
    assert_eq!(local.get_local(1), Some(123));
    assert_eq!(persistent.favor(5), 9_999);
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
        _ui: &UiManager,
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
pub(crate) struct SceCommandSetRoleResource {
    role: ScalarOperand,
    attribute: ScalarOperand,
    value: ScalarOperand,
}

impl SceCommandSetRoleResource {
    pub(crate) fn new(role: ScalarOperand, attribute: ScalarOperand, value: ScalarOperand) -> Self {
        Self {
            role,
            attribute,
            value,
        }
    }

    fn apply(&self, local: Option<&SceProcContext>, persistent: &mut PersistentState) {
        let resolve = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => {
                Some(persistent.get_global(var).unwrap_or(0))
            }
            ScalarOperand::Variable(var) => local.and_then(|local| local.get_local(var)),
        };
        let (Some(role), Some(attribute), Some(value)) = (
            resolve(self.role),
            resolve(self.attribute),
            resolve(self.value),
        ) else {
            log::warn!("SCE SetRoleResource could not resolve a scalar operand: {self:?}");
            return;
        };
        let role = i32::from(role as u16);
        if !Resource::try_from(attribute).is_ok_and(|resource| {
            persistent
                .stats_mut()
                .write_script_resource(role, resource, value)
        }) {
            log::warn!("SCE SetRoleResource: unsupported role/attribute {role}/{attribute}");
        }
    }
}

impl SceCommand for SceCommandSetRoleResource {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut().as_deref(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

#[cfg(test)]
#[test]
fn opcode_41_changes_only_the_selected_current_resource() {
    use crate::openpal3::states::stats::Resources;
    use ScalarOperand::{Literal, Variable};

    let mut persistent = PersistentState::new("OpenPAL3".into());
    let before = Resources {
        hp: 80,
        qi: 40,
        mp: 60,
    };
    persistent.stats_mut().set_battle_resources(0, before);
    persistent.stats_mut().set_battle_resources(1, before);
    SceCommandSetRoleResource::new(Literal(0), Literal(0), Literal(1)).apply(None, &mut persistent);
    assert_eq!(
        persistent.stats().character(0).unwrap().current(),
        Resources { hp: 1, ..before }
    );
    persistent.set_global(-32765, 1);
    SceCommandSetRoleResource::new(Literal(0x10000), Literal(2), Variable(-32765))
        .apply(None, &mut persistent);
    assert_eq!(
        persistent.stats().character(0).unwrap().current(),
        Resources {
            hp: 1,
            qi: 40,
            mp: 1,
        }
    );
    assert_eq!(persistent.stats().character(1).unwrap().current(), before);
    assert_eq!(persistent.get_global(-32765), Some(1));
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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
        _ui: &UiManager,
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
