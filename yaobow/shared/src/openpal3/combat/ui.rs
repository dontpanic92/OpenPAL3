use std::rc::Rc;

use crate::openpal3::loaders::stats::StatsData;
use imgui::{Condition, ProgressBar, Ui};

use super::{
    battle::AttackError,
    commands::{ActionId, AttackMarkers, BattleCommands, CommandError},
    magic::{SpellError, SpellTargets},
    party_hud::PartyHud,
    spell_scroll::SpellScroll,
    spell_selection,
    target_selection::attack_default,
    timeline::{ACTOR_SLOTS, READY_THRESHOLD},
    timeline_hud::TimelineHud,
    ui_skin::BattleUiSkin,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleUiCommand {
    Attack {
        source: usize,
        target: usize,
    },
    Defend {
        source: usize,
    },
    Spell {
        source: usize,
        spell: u32,
        targets: SpellTargets,
    },
}

#[derive(Clone, Copy, Default)]
enum NativeTargetFrame {
    #[default]
    Detached,
    SpellQueued,
    Opening,
    Active,
    Completed(Option<BattleUiCommand>),
    Returning,
}

#[derive(Default)]
pub struct BattleUi {
    source: Option<usize>,
    selecting_target: bool,
    pending: Option<BattleUiCommand>,
    skin: Option<Rc<BattleUiSkin>>,
    party: Option<PartyHud>,
    timeline: TimelineHud,
    models: [String; ACTOR_SLOTS],
    now: f32,
    audio: Vec<super::audio_playback::AudioCue>,
    target: Option<usize>,
    spell_data: Option<Rc<StatsData>>,
    selecting_spell: bool,
    spell: Option<u32>,
    spell_tabs: [usize; 5],
    spell_description: String,
    spell_scroll: [SpellScroll; 6],
    spell_first: [usize; 6],
    spell_hover: [Option<usize>; 6],
    spell_enabled: Vec<u32>,
    spell_keys: spell_selection::SpellKeys,
    spell_mouse: spell_selection::SpellMouse,
    cancel_keys: spell_selection::SpellKeys,
    right_mouse: spell_selection::SpellMouse,
    command_buttons: super::ui_skin::CommandButtons,
    command_enabled: [bool; 9],
    command_source: Option<usize>,
    target_frame: NativeTargetFrame,
    target_invalidated: bool,
    source_cancel_frames: Option<u8>,
    source_cancel_return_sound: bool,
    command_consumed: bool,
    spell_names: super::spell_name::SpellNameBanners,
}

impl BattleUi {
    pub(super) fn advance_spell_name(
        &mut self,
        source: usize,
        spell: u32,
        step: super::spell_name::SpellNameStep,
    ) {
        self.spell_names.apply(source, spell, step);
    }

    pub(super) fn draw_spell_names(&self, ui: &imgui::Ui, data: Option<&StatsData>) {
        let spells = self.spell_names.visible();
        if let Some(skin) = &self.skin {
            skin.spell_names(ui, spells);
            return;
        }
        let Some(data) = data.filter(|_| spells.iter().any(Option::is_some)) else {
            return;
        };
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        ui.window("Experimental combat spell names")
            .flags(imgui::WindowFlags::NO_INPUTS)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .position(
                [
                    (width - 800. * scale) / 2. + 300. * scale,
                    (height - 600. * scale) / 2. + 30. * scale,
                ],
                Condition::Always,
            )
            .size([200. * scale, 60. * scale], Condition::Always)
            .build(|| {
                for spell in spells.into_iter().flatten() {
                    if let Some(definition) = data.magic(spell) {
                        ui.text(&definition.name);
                    }
                }
            });
    }

    pub(super) fn take_audio(&mut self) -> Vec<super::audio_playback::AudioCue> {
        std::mem::take(&mut self.audio)
    }

    pub(super) fn enable_player_spells(&mut self, data: Rc<StatsData>) {
        self.spell_data = Some(data);
    }

    pub(super) fn set_skin(
        &mut self,
        skin: Rc<BattleUiSkin>,
        commands: &BattleCommands,
        models: &[String; ACTOR_SLOTS],
    ) -> anyhow::Result<()> {
        skin.validate_timeline_models(commands.battle(), models)?;
        self.party = Some(PartyHud::new(commands.battle())?);
        self.models.clone_from(models);
        self.timeline = TimelineHud::default();
        self.now = 0.;
        self.command_source = None;
        self.skin = Some(skin);
        Ok(())
    }

    pub(super) fn advance_party(
        &mut self,
        commands: &BattleCommands,
        delta: f32,
        now: f32,
    ) -> anyhow::Result<()> {
        if let Some(party) = &mut self.party {
            party.advance(commands.battle(), delta, now)?;
            self.now = now;
        }
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        self.source.is_some()
    }

    pub(super) fn selected_source(&self) -> Option<usize> {
        self.source
    }

    pub(super) fn native_selected_source(&self) -> Option<usize> {
        self.skin.as_ref().and(self.source)
    }

    pub(super) fn cancel_unavailable_source(
        &mut self,
        commands: &BattleCommands,
        actor_idle: [bool; ACTOR_SLOTS],
    ) {
        if self.source_cancel_frames.is_some() {
            return;
        }
        if self.source.is_some_and(|source| {
            !actor_idle[source] || !commands.ready_actors().any(|actor| actor == source)
        }) {
            self.cancel();
        }
    }

    pub(super) fn notify_death(&mut self, slot: usize) {
        if self.skin.is_none() || self.source != Some(slot) || self.source_cancel_frames.is_some() {
            return;
        }
        // Native list and Attack selectors have another callback to retire first.
        let delayed = self.pending.is_none()
            && matches!(
                self.target_frame,
                NativeTargetFrame::Detached
                    | NativeTargetFrame::Opening
                    | NativeTargetFrame::Active
                    | NativeTargetFrame::Completed(_)
            )
            && (self.selecting_spell || (self.selecting_target && self.spell.is_none()));
        self.source_cancel_return_sound = matches!(self.target_frame, NativeTargetFrame::Returning);
        self.source_cancel_frames = Some(if delayed { 2 } else { 1 });
        self.pending = None;
        self.target_frame = NativeTargetFrame::Detached;
    }

    pub(super) fn select_ready_source(
        &mut self,
        commands: &BattleCommands,
        actor_idle: [bool; ACTOR_SLOTS],
    ) {
        if self.skin.is_none() || self.is_open() || self.pending.is_some() || self.command_consumed
        {
            return;
        }
        if let Some(source) = commands.ready_actors().find(|&slot| {
            slot < 5
                && actor_idle[slot]
                && !commands
                    .battle()
                    .actor(slot)
                    .unwrap()
                    .unsupported_turn_effects
        }) {
            if self.select_source(commands, source) {
                self.target_frame = NativeTargetFrame::Returning;
            }
        }
    }

    pub(super) fn begin_command_frame(&mut self) {
        self.command_consumed = false;
    }

    pub(super) fn restore_rejected_command(
        &mut self,
        commands: &BattleCommands,
        command: BattleUiCommand,
        actor_idle: [bool; ACTOR_SLOTS],
    ) {
        if self.skin.is_none() {
            return;
        }
        let source = match command {
            BattleUiCommand::Attack { source, .. } | BattleUiCommand::Spell { source, .. } => {
                source
            }
            BattleUiCommand::Defend { .. } => return,
        };
        if source >= 5 || !actor_idle[source] || !self.select_source(commands, source) {
            return;
        }
        if matches!(command, BattleUiCommand::Spell { .. }) {
            if !self.open_spells(commands) {
                self.cancel();
                return;
            }
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
    }

    pub(super) fn selecting_scene_target(&self) -> bool {
        self.skin.is_some()
            && self.selecting_target
            && !matches!(
                self.target_frame,
                NativeTargetFrame::SpellQueued | NativeTargetFrame::Completed(_)
            )
    }

    pub(super) fn selected_scene_actors(&self, commands: &BattleCommands) -> [bool; ACTOR_SLOTS] {
        let empty = [false; ACTOR_SLOTS];
        if self.skin.is_none() || self.pending.is_some() || self.source_cancel_frames.is_some() {
            return empty;
        }
        if matches!(
            self.target_frame,
            NativeTargetFrame::SpellQueued
                | NativeTargetFrame::Opening
                | NativeTargetFrame::Completed(_)
        ) {
            return empty;
        }
        let selected = if self.selecting_target {
            if let Some(spell) = self.spell {
                let Some(definition) = self.spell_data.as_ref().and_then(|data| data.magic(spell))
                else {
                    return empty;
                };
                return match self.target.and_then(|anchor| {
                    spell_selection::targets(commands.battle(), definition.target_mode, anchor)
                }) {
                    Some(SpellTargets::Single(target)) => {
                        std::array::from_fn(|slot| slot == target)
                    }
                    Some(SpellTargets::Group(mask)) => mask,
                    None => empty,
                };
            }
            self.target.filter(|&target| {
                self.source.is_some_and(|source| {
                    Self::validate_attack_selection(commands, source, target).is_ok()
                })
            })
        } else {
            self.source
        };
        std::array::from_fn(|slot| {
            selected == Some(slot) && commands.battle().actor(slot).is_some()
        })
    }

    pub(super) fn selected_scene_labels(&self, commands: &BattleCommands) -> [bool; ACTOR_SLOTS] {
        if self.source_cancel_frames.is_some() {
            return [false; ACTOR_SLOTS];
        }
        // Defend retains label118 until handoff, independently of model112.
        if self.skin.is_some() {
            if matches!(
                self.target_frame,
                NativeTargetFrame::SpellQueued | NativeTargetFrame::Opening
            ) {
                return std::array::from_fn(|slot| {
                    self.source == Some(slot) && commands.battle().actor(slot).is_some()
                });
            }
            if matches!(self.target_frame, NativeTargetFrame::Completed(_)) {
                return [false; ACTOR_SLOTS];
            }
            if let Some(BattleUiCommand::Defend { source }) = self.pending {
                return std::array::from_fn(|slot| {
                    slot == source && commands.battle().actor(slot).is_some()
                });
            }
        }
        self.selected_scene_actors(commands)
    }

    pub(super) fn required_actor_owners(&self, commands: &BattleCommands) -> [bool; ACTOR_SLOTS] {
        let selected = self.selected_scene_actors(commands);
        // A completed selector owns its targets before the next update publishes them.
        let command = self.pending.or(match self.target_frame {
            NativeTargetFrame::Completed(command) => command,
            _ => None,
        });
        std::array::from_fn(|slot| {
            selected[slot]
                || self.source == Some(slot)
                || match command {
                    Some(BattleUiCommand::Attack { source, target }) => {
                        slot == source || slot == target
                    }
                    Some(BattleUiCommand::Defend { source }) => slot == source,
                    Some(BattleUiCommand::Spell {
                        source, targets, ..
                    }) => {
                        slot == source
                            || match targets {
                                SpellTargets::Single(target) => slot == target,
                                SpellTargets::Group(mask) => mask[slot],
                            }
                    }
                    None => false,
                }
        })
    }

    pub(super) fn scene_label(
        &self,
        commands: &BattleCommands,
        camera: &radiance::scene::Camera,
        size: [f32; 2],
        slot: usize,
        anchor: radiance::math::Vec3,
    ) -> Option<(String, [i32; 2])> {
        if !self
            .selected_scene_labels(commands)
            .get(slot)
            .copied()
            .unwrap_or(false)
        {
            return None;
        }
        let actor = commands.battle().actor(slot)?;
        let skin = self.skin.as_ref()?;
        let name = actor.role_id.and_then(|id| skin.role_name(id));
        let model = &self.models[slot];
        let concealed = slot >= 5 && (model.starts_with('B') || model.starts_with('b'));
        let text = super::target_label::text(
            actor.vitals.current.hp,
            actor.vitals.maximum.hp,
            concealed,
            name,
        )?;
        let position = super::target_label::position(camera, size, anchor, slot, self.now, &text)?;
        Some((text, position))
    }

    pub(super) fn draw_scene_label(
        &self,
        ui: &Ui,
        commands: &BattleCommands,
        camera: &radiance::scene::Camera,
        slot: usize,
        anchor: radiance::math::Vec3,
    ) {
        if let Some((text, position)) =
            self.scene_label(commands, camera, ui.io().display_size, slot, anchor)
        {
            super::target_label::draw(ui, &text, position);
            if slot >= 5 {
                if let Some(actor) = commands.battle().actor(slot) {
                    self.skin
                        .as_ref()
                        .unwrap()
                        .enemy_statuses(ui, actor, position);
                }
            }
        }
    }

    pub fn cancel(&mut self) {
        self.source_cancel_frames = None;
        self.source_cancel_return_sound = false;
        self.target_frame = NativeTargetFrame::Detached;
        self.command_source = None;
        self.source = None;
        self.selecting_target = false;
        self.pending = None;
        self.target = None;
        self.selecting_spell = false;
        self.spell = None;
        self.spell_description.clear();
        self.spell_scroll = Default::default();
        self.spell_first = Default::default();
        self.spell_hover = Default::default();
    }

    fn back(&mut self) {
        self.target_frame = NativeTargetFrame::Detached;
        if self.selecting_target {
            self.selecting_target = false;
            self.target = None;
            self.pending = None;
            self.selecting_spell = self.spell.take().is_some();
            self.spell_description.clear();
            self.spell_scroll = Default::default();
            self.spell_first = Default::default();
            self.spell_hover = Default::default();
            if self.selecting_spell && self.skin.is_some() {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa003".into(),
                });
            }
        } else if self.selecting_spell {
            self.selecting_spell = false;
        } else {
            self.cancel();
        }
    }

    pub fn select_source(&mut self, commands: &BattleCommands, source: usize) -> bool {
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || source >= 5
            || !commands.ready_actors().any(|actor| actor == source)
        {
            return false;
        }
        if self.source != Some(source) || self.selecting_target || self.selecting_spell {
            self.command_source = None;
        }
        self.source = Some(source);
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.target = None;
        self.selecting_spell = false;
        self.spell = None;
        self.spell_description.clear();
        true
    }

    pub fn attack_targets(commands: &BattleCommands, source: usize) -> Vec<usize> {
        (5..ACTOR_SLOTS)
            .filter(|&target| Self::validate_attack_selection(commands, source, target).is_ok())
            .collect()
    }

    pub(super) fn validate_attack_selection(
        commands: &BattleCommands,
        source: usize,
        target: usize,
    ) -> Result<(), CommandError> {
        commands.validate_attack_command(source, target, Some(AttackMarkers::NATIVE))?;
        if commands.battle().actor(target).unwrap().vitals.invulnerable {
            return Err(CommandError::Attack(AttackError::InvalidTarget));
        }
        Ok(())
    }

    fn default_target(commands: &BattleCommands, source: usize) -> Option<usize> {
        let targets = Self::attack_targets(commands, source);
        attack_default(
            commands.battle(),
            std::array::from_fn(|slot| targets.contains(&slot)),
        )
    }

    fn selection_targets(&self, commands: &BattleCommands) -> Vec<usize> {
        if self.spell.is_some() {
            spell_selection::eligible(commands.battle())
                .into_iter()
                .enumerate()
                .filter_map(|(slot, eligible)| eligible.then_some(slot))
                .collect()
        } else {
            Self::attack_targets(commands, self.source.unwrap())
        }
    }

    fn selection_default(&self, commands: &BattleCommands) -> Option<usize> {
        if let Some(spell) = self.spell {
            let single = self.spell_data.as_ref()?.magic(spell)?.target_mode == 3;
            super::target_selection::opponent_default(
                commands.battle(),
                if single {
                    spell_selection::eligible(commands.battle())
                } else {
                    [true; ACTOR_SLOTS]
                },
                single,
            )
        } else {
            Self::default_target(commands, self.source?)
        }
    }

    fn selection_available(&self, commands: &BattleCommands) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        if let Some(spell) = self.spell {
            spell_selection::targets(
                commands.battle(),
                self.spell_data
                    .as_ref()
                    .unwrap()
                    .magic(spell)
                    .unwrap()
                    .target_mode,
                target,
            )
            .is_some()
        } else {
            self.source.is_some_and(|source| {
                Self::validate_attack_selection(commands, source, target).is_ok()
            })
        }
    }

    pub fn open_spells(&mut self, commands: &BattleCommands) -> bool {
        if self.source.is_none()
            || self.pending.is_some()
            || self.spell_data.is_none()
            || commands.battle().party_magic().is_none()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_spell = true;
        self.selecting_target = false;
        self.spell = None;
        self.target = None;
        self.spell_description.clear();
        let groups = spell_selection::rows(
            self.spell_data.as_ref().unwrap(),
            commands.battle().party_magic().unwrap(),
            self.source.unwrap(),
        );
        // Native 4f9390 captures widget availability once per 4dcf80 entry.
        self.spell_enabled = groups
            .iter()
            .flatten()
            .filter(|row| self.spell_availability(commands, row.definition.id).is_ok())
            .map(|row| row.definition.id)
            .collect();
        self.spell_scroll =
            std::array::from_fn(|tab| super::spell_scroll::SpellScroll::new(groups[tab].len(), 0));
        self.spell_first = Default::default();
        self.spell_hover = Default::default();
        true
    }

    fn spell_row_enabled(&self, spell: u32) -> bool {
        self.spell_enabled.contains(&spell)
    }

    fn spell_availability(
        &self,
        commands: &BattleCommands,
        spell: u32,
    ) -> Result<(), CommandError> {
        let source = self.source.ok_or(CommandError::NotReady)?;
        let data = self
            .spell_data
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        let definition = data
            .magic(spell)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let anchor = spell_selection::eligible(commands.battle())
            .into_iter()
            .position(|eligible| eligible)
            .ok_or(CommandError::Spell(SpellError::InvalidTarget))?;
        let targets = spell_selection::targets(commands.battle(), definition.target_mode, anchor)
            .ok_or(CommandError::Spell(SpellError::UnsupportedKind))?;
        commands.validate_player_spell_command(source, spell, targets, data)
    }

    fn select_spell_tab(
        &mut self,
        commands: &BattleCommands,
        groups: &[Vec<spell_selection::SpellRow<'_>>; 6],
        tab: usize,
    ) {
        self.spell_tabs[self.source.unwrap()] = tab;
        self.spell_description.clear();
        if let Some(row) = self.spell_hover[tab]
            .and_then(|selected| groups[tab].get(self.spell_first[tab] + selected))
        {
            if self.spell_availability(commands, row.definition.id).is_ok() {
                self.spell_description = row.description().to_owned();
            }
        }
    }

    pub fn begin_spell(&mut self, commands: &BattleCommands, spell: u32) -> bool {
        if !self.selecting_spell
            || self.pending.is_some()
            || !self.spell_row_enabled(spell)
            || self.spell_availability(commands, spell).is_err()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.target_invalidated = false;
        self.spell = Some(spell);
        self.selecting_spell = false;
        self.selecting_target = true;
        self.target = self.selection_default(commands);
        true
    }

    fn notify_spell_activation(&mut self, spell: u32) -> Option<u32> {
        if !self.selecting_spell || self.pending.is_some() || !self.spell_row_enabled(spell) {
            return None;
        }
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa002".into(),
            });
        }
        Some(spell)
    }

    pub(super) fn validate_spell_selection(
        commands: &BattleCommands,
        source: usize,
        spell: u32,
        targets: SpellTargets,
        data: &StatsData,
    ) -> Result<(), CommandError> {
        let mask = spell_selection::eligible(commands.battle());
        let valid = match targets {
            SpellTargets::Single(target) => mask.get(target).copied().unwrap_or(false),
            SpellTargets::Group(selected) => selected.contains(&true) && selected == mask,
        };
        if !valid {
            return Err(CommandError::Spell(SpellError::InvalidTarget));
        }
        commands.validate_player_spell_command(source, spell, targets, data)
    }

    pub(super) fn validate_spell_packet(
        commands: &BattleCommands,
        source: usize,
        spell: u32,
        targets: SpellTargets,
        data: &StatsData,
    ) -> Result<(), CommandError> {
        let mask = spell_selection::eligible(commands.battle());
        let valid = match targets {
            SpellTargets::Single(target) => mask.get(target).copied().unwrap_or(false),
            SpellTargets::Group(selected) => selected
                .into_iter()
                .zip(mask)
                .any(|(selected, eligible)| selected && eligible),
        };
        if !valid {
            return Err(CommandError::Spell(SpellError::InvalidTarget));
        }
        commands.validate_player_spell_packet(source, spell, targets, data)
    }

    pub fn begin_attack(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.pending.is_some() || Self::attack_targets(commands, source).is_empty() {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.target_invalidated = false;
        self.selecting_target = true;
        self.selecting_spell = false;
        self.spell = None;
        self.target = Self::default_target(commands, source);
        true
    }

    pub fn choose_target(&mut self, commands: &BattleCommands, target: usize) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some() || !self.selecting_target || self.pending.is_some() {
            return false;
        }
        if let Some(spell) = self.spell {
            let data = self.spell_data.as_ref().unwrap();
            let Some(targets) = spell_selection::targets(
                commands.battle(),
                data.magic(spell).unwrap().target_mode,
                target,
            ) else {
                return false;
            };
            if Self::validate_spell_selection(commands, source, spell, targets, data).is_err() {
                return false;
            }
            self.pending = Some(BattleUiCommand::Spell {
                source,
                spell,
                targets,
            });
        } else {
            if !Self::attack_targets(commands, source).contains(&target) {
                return false;
            }
            self.pending = Some(BattleUiCommand::Attack { source, target });
        }
        self.target = Some(target);
        true
    }

    pub fn choose_defend(&mut self) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some() || self.pending.is_some() {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.pending = Some(BattleUiCommand::Defend { source });
        true
    }

    /// UI paints before director updates. Revalidate the deferred click on the
    /// game thread; neither drawing nor selecting a target applies an effect.
    pub fn apply_pending(
        &mut self,
        commands: &mut BattleCommands,
    ) -> Result<Option<ActionId>, CommandError> {
        let Some(command) = self.take_pending() else {
            return Ok(None);
        };
        let source = match command {
            BattleUiCommand::Attack { source, .. }
            | BattleUiCommand::Defend { source }
            | BattleUiCommand::Spell { source, .. } => source,
        };
        if source >= 5 || !commands.ready_actors().any(|actor| actor == source) {
            return Err(CommandError::NotReady);
        }
        match command {
            BattleUiCommand::Attack { source, target } => {
                Self::validate_attack_selection(commands, source, target)?;
                commands.queue_attack_with_markers(source, target, AttackMarkers::NATIVE)
            }
            BattleUiCommand::Defend { source } => commands.queue_defend(source),
            BattleUiCommand::Spell {
                source,
                spell,
                targets,
            } => {
                let data = self
                    .spell_data
                    .as_ref()
                    .ok_or(CommandError::UnsupportedPresentation)?;
                Self::validate_spell_packet(commands, source, spell, targets, data)?;
                commands.queue_player_spell_packet(source, spell, targets, data)
            }
        }
        .map(Some)
    }

    pub(super) fn take_pending(&mut self) -> Option<BattleUiCommand> {
        let command = self.pending.take()?;
        // The native consumer does not rescan ready sources in its consumption pass.
        self.command_consumed = true;
        self.target_frame = NativeTargetFrame::Detached;
        self.source = None;
        self.selecting_target = false;
        self.target = None;
        self.selecting_spell = false;
        self.spell = None;
        Some(command)
    }

    /// Functional host controls; native atlas composition is a separate layer.
    pub fn draw(&mut self, ui: &Ui, commands: &BattleCommands, names: &[String; ACTOR_SLOTS]) {
        self.draw_with_actor_idle(ui, commands, names, [true; ACTOR_SLOTS], true, None);
    }

    pub(super) fn draw_with_actor_idle(
        &mut self,
        ui: &Ui,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        defend_supported: bool,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
    ) -> bool {
        let cancelling = self.source_cancel_frames.is_some();
        self.draw_controls(
            ui,
            commands,
            names,
            actor_idle,
            defend_supported,
            scene_hits,
        );
        if let Some(skin) = &self.skin {
            let selected = self.selected_scene_labels(commands);
            let markers = self.timeline.markers(commands.battle(), selected, self.now);
            skin.timeline(ui, &self.models, &markers);
        }
        cancelling && self.source.is_none()
    }

    fn draw_controls(
        &mut self,
        ui: &Ui,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        defend_supported: bool,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
    ) {
        let spell_keys = self.spell_keys.update([
            ui.is_key_down(imgui::Key::UpArrow),
            ui.is_key_down(imgui::Key::DownArrow),
            ui.is_key_down(imgui::Key::Enter),
        ]);
        let now = (ui.time() * 1000.) as u64 as u32;
        let spell_mouse = self
            .spell_mouse
            .update(ui.is_mouse_down(imgui::MouseButton::Left), now);
        let right_mouse = self
            .right_mouse
            .update(ui.is_mouse_down(imgui::MouseButton::Right), now);
        let cancel_key =
            self.cancel_keys
                .update([ui.is_key_down(imgui::Key::Escape), false, false])[0];
        if let Some(frames) = self.source_cancel_frames {
            // Global input visits the old wheel before selector retirement hides it.
            if self.command_source.is_some() && !self.selecting_target && !self.selecting_spell {
                let command = self.skin.as_ref().unwrap().retire_command_input(
                    ui,
                    self.command_enabled,
                    &mut self.command_buttons,
                    spell_mouse,
                );
                self.audio.append(&mut self.command_buttons.audio);
                if matches!(command, Some(0 | 2)) {
                    if command == Some(2) {
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa003".into(),
                        });
                    }
                    self.command_source = None;
                    self.source_cancel_frames = Some(1);
                    return;
                }
            }
            if frames == 1 {
                if self.source_cancel_return_sound {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa003".into(),
                    });
                }
                self.cancel();
            } else {
                self.source_cancel_frames = Some(frames - 1);
            }
            return;
        }
        self.cancel_unavailable_source(commands, actor_idle);
        let target_frame = std::mem::take(&mut self.target_frame);
        let skip_controls = matches!(
            target_frame,
            NativeTargetFrame::SpellQueued | NativeTargetFrame::Completed(_)
        );
        let skip_wheel_input = matches!(target_frame, NativeTargetFrame::Returning);
        match target_frame {
            NativeTargetFrame::SpellQueued => self.target_frame = NativeTargetFrame::Opening,
            NativeTargetFrame::Opening | NativeTargetFrame::Active => {
                self.target_frame = NativeTargetFrame::Active;
            }
            NativeTargetFrame::Completed(Some(command))
                if !matches!(
                    command,
                    BattleUiCommand::Spell { targets: SpellTargets::Group(selected), .. }
                        if !selected.into_iter()
                            .zip(spell_selection::eligible(commands.battle()))
                            .any(|(selected, eligible)| selected && eligible)
                ) =>
            {
                self.pending = Some(command);
            }
            NativeTargetFrame::Completed(_) => {
                self.back();
                if self.selecting_spell {
                    self.open_spells(commands);
                } else {
                    self.target_frame = NativeTargetFrame::Returning;
                }
            }
            NativeTargetFrame::Detached | NativeTargetFrame::Returning => {}
        }
        if self.source.is_none() || self.selecting_target || self.selecting_spell {
            self.command_source = None;
        }
        let target_cancel =
            !skip_controls && self.selecting_target && (cancel_key || right_mouse.first_clicked);
        // The native wheel ignores 0x80; spell cancellation is arbitrated before its children.
        if self.skin.is_none()
            && !self.selecting_target
            && (ui.is_key_pressed_no_repeat(imgui::Key::Escape)
                || ui.is_mouse_clicked(imgui::MouseButton::Right))
        {
            self.back();
        }
        if !skip_controls && self.selecting_target && self.pending.is_none() {
            let invalidated = std::mem::take(&mut self.target_invalidated);
            if (self.skin.is_none() && !self.selection_available(commands))
                || (self.skin.is_some() && invalidated)
            {
                self.target = self.selection_default(commands);
                if self.skin.is_some() && self.target.is_none() {
                    self.target_frame = NativeTargetFrame::Completed(None);
                }
            }
            if let Some(hits) =
                scene_hits.filter(|_| !matches!(self.target_frame, NativeTargetFrame::Completed(_)))
            {
                // Native 4fd3d0 scans ascending slots: the last eligible hit
                // wins, with no depth sort; a miss retains the current target.
                if let Some(target) = self
                    .selection_targets(commands)
                    .into_iter()
                    .rfind(|&slot| hits[slot])
                {
                    self.target = Some(target);
                }
                if self.spell_mouse.target_clicked() {
                    if let Some(target) = self.target {
                        self.choose_target(commands, target);
                    }
                }
                // Native feedback clears now; its cached eligibility redirects next update.
                self.target_invalidated = self.skin.is_some()
                    && self.target.is_some()
                    && !self.selection_available(commands);
            }
        }
        if matches!(self.target_frame, NativeTargetFrame::Active) {
            if target_cancel && scene_hits.is_some() {
                self.pending = None;
                self.target_frame = NativeTargetFrame::Completed(None);
            } else if let Some(command) = self.pending.take() {
                self.target_frame = NativeTargetFrame::Completed(Some(command));
            }
        } else if target_cancel && (scene_hits.is_some() || self.skin.is_none()) {
            self.back();
        }
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            .map(|font| ui.push_font(font));
        if let Some(skin) = self.skin.clone() {
            let enabled = std::array::from_fn(|slot| {
                self.pending.is_none()
                    && actor_idle[slot]
                    && commands.ready_actors().any(|source| source == slot)
            });
            if let Some(role) =
                skin.party(ui, self.party.as_ref().unwrap(), commands.battle(), enabled)
            {
                self.select_source(commands, role);
            }
        }
        if self.skin.is_none() {
            ui.window("PAL3 battle party")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .movable(false)
                .always_auto_resize(true)
                .position([12., height - 12.], Condition::Always)
                .position_pivot([0., 1.])
                .build(|| {
                    for (slot, name) in names.iter().enumerate().take(5) {
                        let Some(actor) = commands.battle().actor(slot) else {
                            continue;
                        };
                        let enabled = actor_idle[slot]
                            && commands.ready_actors().any(|source| source == slot);
                        let _group = ui.begin_group();
                        let current = actor.vitals.current;
                        ui.text(format!(
                            "{name}  精 {}  气 {}  神 {}",
                            current.hp, current.qi, current.mp
                        ));
                        if let Some(meter) = commands.battle().timeline().meter(slot) {
                            ProgressBar::new(
                                (meter.ready as f32 / READY_THRESHOLD as f32).clamp(0., 1.),
                            )
                            .size([240., 8.])
                            .overlay_text("")
                            .build(ui);
                        }
                        let _disabled = ui.begin_disabled(!enabled || self.pending.is_some());
                        if ui.button(format!("选择 {name}##battle-role-{slot}")) {
                            self.select_source(commands, slot);
                        }
                    }
                });
        }
        if skip_controls {
            if self.selecting_spell && self.skin.is_some() {
                self.draw_spell_menu(ui, commands, [false; 3], None, false);
            }
            return;
        }
        // A returning native root must not receive the canceled target's input frame.
        if self.skin.is_some() && target_cancel && !self.selecting_target {
            return;
        }
        if self.selecting_spell {
            // The hidden spell root did not receive the target's cancel frame.
            if target_cancel {
                return;
            }
            self.draw_spell_menu(
                ui,
                commands,
                spell_keys,
                Some(spell_mouse),
                self.skin.is_some() && (cancel_key || right_mouse.first_clicked),
            );
            return;
        }
        if let Some(skin) = self.skin.clone() {
            if self.source.is_none() {
                return;
            }
            if matches!(self.pending, Some(BattleUiCommand::Defend { .. })) {
                return;
            }
            if !self.selecting_target {
                let source = self.source.unwrap();
                if self.command_source != Some(source) {
                    self.command_source = Some(source);
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa003".into(),
                    });
                }
                let mut enabled = [false; 9];
                enabled[0] =
                    self.pending.is_none() && !Self::attack_targets(commands, source).is_empty();
                enabled[8] = self.pending.is_none() && defend_supported;
                enabled[2] = self.pending.is_none()
                    && self.spell_data.is_some()
                    && commands.battle().party_magic().is_some();
                self.command_enabled = enabled;
                let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                let [left, top, right, bottom] = super::ui_skin::COMMAND_PANEL;
                ui.window("PAL3 native battle commands")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .movable(false)
                    .scroll_bar(false)
                    .scrollable(false)
                    .bg_alpha(0.)
                    .size(
                        [(right - left) * scale, (bottom - top) * scale],
                        Condition::Always,
                    )
                    .position(
                        [
                            (width - 800. * scale) / 2. + left * scale,
                            (height - 600. * scale) / 2. + top * scale,
                        ],
                        Condition::Always,
                    )
                    .build(|| {
                        let command = if skip_wheel_input {
                            None
                        } else {
                            skin.command_input(
                                ui,
                                enabled,
                                scale,
                                &mut self.command_buttons,
                                spell_mouse,
                                true,
                            )
                        };
                        self.audio.append(&mut self.command_buttons.audio);
                        if let Some(command) = command {
                            match command {
                                0 => {
                                    if self.begin_attack(commands) {
                                        self.target_frame = NativeTargetFrame::Opening;
                                    }
                                }
                                8 => {
                                    self.choose_defend();
                                }
                                2 => {
                                    if self.open_spells(commands) {
                                        self.audio.push(super::audio_playback::AudioCue {
                                            name: "wa003".into(),
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !self.selecting_target
                            && !self.selecting_spell
                            && !matches!(self.pending, Some(BattleUiCommand::Defend { .. }))
                        {
                            skin.commands(ui, enabled, scale, &self.command_buttons);
                        }
                    });
                if self.selecting_spell {
                    // This root was shown by the selector after global input dispatch.
                    self.draw_spell_menu(ui, commands, [false; 3], None, false);
                }
                return;
            }
        }
        if self.selecting_target && scene_hits.is_some() {
            return;
        }
        ui.window("PAL3 battle commands")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .always_auto_resize(true)
            .position(
                [
                    width - 12.,
                    height
                        - if self.skin.is_some() {
                            120. * scale
                        } else {
                            12.
                        },
                ],
                Condition::Always,
            )
            .position_pivot([1., 1.])
            .build(|| {
                let Some(source) = self.source else {
                    ui.text("等待行动");
                    return;
                };
                ui.text(&names[source]);
                if self.selecting_target {
                    ui.text(if self.spell.is_some() {
                        "选择仙术目标"
                    } else {
                        "选择攻击目标"
                    });
                    for target in self.selection_targets(commands) {
                        let _disabled = ui.begin_disabled(self.pending.is_some());
                        if ui.button(format!("{}##battle-target-{target}", names[target])) {
                            self.choose_target(commands, target);
                        }
                        if ui.is_item_hovered() {
                            self.target = Some(target);
                        }
                    }
                } else {
                    {
                        let _disabled = ui.begin_disabled(
                            self.pending.is_some()
                                || Self::attack_targets(commands, source).is_empty(),
                        );
                        if ui.button("攻击") {
                            self.begin_attack(commands);
                        }
                    }
                    {
                        let _disabled = ui.begin_disabled(
                            self.spell_data.is_none() || commands.battle().party_magic().is_none(),
                        );
                        if ui.button("仙术") {
                            self.open_spells(commands);
                        }
                    }
                    {
                        let _disabled =
                            ui.begin_disabled(self.pending.is_some() || !defend_supported);
                        if ui.button("防御") {
                            self.choose_defend();
                        }
                        if !defend_supported
                            && ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            )
                        {
                            ui.tooltip_text("尚未实现，不能使用");
                        }
                    }
                    {
                        let _disabled = ui.begin_disabled(true);
                        for label in ["特技", "物品", "逃跑"] {
                            ui.button(label);
                            if ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) {
                                ui.tooltip_text("尚未实现，不能使用");
                            }
                        }
                    }
                }
                if ui.button("取消") {
                    self.back();
                }
            });
    }

    fn notify_spell_scroll(
        &mut self,
        commands: &BattleCommands,
        rows: &[spell_selection::SpellRow<'_>],
        tab: usize,
        first: usize,
    ) {
        // Native 43e480 rejects an unselected list's origin change, not the thumb.
        if let Some(selected) = self.spell_hover[tab] {
            self.spell_first[tab] = first;
            if let Some(row) = rows.get(first + selected) {
                if self.spell_availability(commands, row.definition.id).is_ok() {
                    self.spell_description = row.description().to_owned();
                }
            }
        }
    }

    fn draw_spell_menu(
        &mut self,
        ui: &Ui,
        commands: &BattleCommands,
        keys: [bool; 3],
        input: Option<spell_selection::SpellMouseInput>,
        mut canceled: bool,
    ) {
        let source = self.source.unwrap();
        let data = self.spell_data.as_ref().unwrap().clone();
        let Some(magic) = commands.battle().party_magic() else {
            self.cancel();
            return;
        };
        let groups = spell_selection::rows(&data, magic, source);
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::PANEL;
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 battle spells")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .scrollable(false)
            .bg_alpha(if self.skin.is_some() { 0. } else { 1. })
            .position(origin, Condition::Always)
            .size(
                [(panel[2] - panel[0]) * scale, (panel[3] - panel[1]) * scale],
                Condition::Always,
            )
            .build(|| {
                if let Some(input) = input {
                    if let Some(skin) = &self.skin {
                        if let Some(tab) = skin.spell_tabs_input(ui, scale, input.clicked) {
                            self.audio.push(super::audio_playback::AudioCue {
                                name: "wa001".into(),
                            });
                            self.select_spell_tab(commands, &groups, tab);
                            if self.spell_hover[tab].is_some_and(|row| {
                                groups[tab].get(self.spell_first[tab] + row).is_some()
                            }) {
                                canceled = false;
                            }
                        }
                    } else {
                        for (tab, label) in ["水", "火", "雷", "风", "土", "双"].iter().enumerate()
                        {
                            ui.set_cursor_pos([(40. + tab as f32 * 32.) * scale, 27. * scale]);
                            ui.button(label);
                            if input.clicked
                                && ui.is_item_hovered_with_flags(
                                    imgui::ItemHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM
                                        | if ui.io().want_capture_mouse {
                                            imgui::ItemHoveredFlags::empty()
                                        } else {
                                            imgui::ItemHoveredFlags::ALLOW_WHEN_OVERLAPPED
                                        },
                                )
                            {
                                self.select_spell_tab(commands, &groups, tab);
                            }
                        }
                    }
                }
                let list = spell_selection::LIST;
                let root = ui.window_pos();
                let tab = self.spell_tabs[source];
                let rows = &groups[tab];
                // Native roots receive held scene input; ImGui's outside-click ownership
                // otherwise suppresses hover until that mouse button is released.
                let pointer_enabled = ui.is_window_hovered_with_flags(
                    imgui::WindowHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM,
                ) || (self.skin.is_some()
                    && ui.is_window_focused()
                    && ui.io().mouse_down.iter().any(|&down| down)
                    && ui.is_mouse_hovering_rect(
                        root,
                        [
                            root[0] + (panel[2] - panel[0]) * scale,
                            root[1] + (panel[3] - panel[1]) * scale,
                        ],
                    ));
                let mouse = if input.is_some() && pointer_enabled {
                    [
                        ((ui.io().mouse_pos[0] - root[0]) / scale - list[0]).floor() as i32,
                        ((ui.io().mouse_pos[1] - root[1]) / scale - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                if let Some(input) = input {
                    let scroll_input = self.spell_scroll[tab].update(
                        rows.len(),
                        mouse,
                        (ui.io().mouse_wheel * 120.) as i32,
                        input.clicked,
                        input.held,
                        ui.io().delta_time,
                    );
                    if let Some(first) = scroll_input.notification {
                        self.notify_spell_scroll(commands, rows, tab, first);
                        if self.spell_hover[tab].is_some_and(|row| {
                            rows.get(first + row).is_some_and(|row| {
                                self.spell_availability(commands, row.definition.id).is_ok()
                            })
                        }) {
                            canceled = false;
                        }
                    }
                    if !scroll_input.consumed {
                        // Later enabled notifications overwrite the native per-frame mailbox.
                        let mut activation = None;
                        let hovered = ((0..186).contains(&mouse[0]) && (4..97).contains(&mouse[1]))
                            .then(|| ((mouse[1] - 4) / 19) as usize)
                            .filter(|&row| {
                                row < rows.len().saturating_sub(self.spell_first[tab]).min(5)
                            });
                        if let Some(selected) = hovered {
                            let row = &rows[self.spell_first[tab] + selected];
                            if self.spell_row_enabled(row.definition.id)
                                && self.spell_hover[tab] != Some(selected)
                            {
                                canceled = false;
                                self.spell_hover[tab] = Some(selected);
                                if self.spell_availability(commands, row.definition.id).is_ok() {
                                    self.spell_description = row.description().to_owned();
                                }
                            }
                        } else {
                            self.spell_hover[tab] = None;
                        }
                        if input.first_clicked {
                            if let Some(selected) = hovered {
                                activation = self.notify_spell_activation(
                                    rows[self.spell_first[tab] + selected].definition.id,
                                );
                                if activation.is_some() {
                                    canceled = false;
                                }
                            }
                        }
                        if ui.is_window_focused() {
                            if let Some(selected) = self.spell_hover[tab] {
                                let direction = if keys[0] {
                                    Some(false)
                                } else if keys[1] {
                                    Some(true)
                                } else {
                                    None
                                };
                                if let Some(down) = direction {
                                    let next = if down {
                                        selected + 1
                                    } else {
                                        selected.saturating_sub(1)
                                    };
                                    self.spell_hover[tab] = Some(next.min(4));
                                    if (!down && next == 0) || (down && next >= 4) {
                                        let first = self.spell_scroll[tab].keyboard_shift(down);
                                        self.notify_spell_scroll(commands, rows, tab, first);
                                    }
                                    let first = self.spell_first[tab];
                                    let selected = (first + self.spell_hover[tab].unwrap())
                                        .min(rows.len() - 1)
                                        - first;
                                    self.spell_hover[tab] = Some(selected);
                                    let row = &rows[first + selected];
                                    if self.spell_row_enabled(row.definition.id) {
                                        if self
                                            .spell_availability(commands, row.definition.id)
                                            .is_ok()
                                        {
                                            self.spell_description = row.description().to_owned();
                                        }
                                        activation = None;
                                        canceled = false;
                                    }
                                }
                                if keys[2] {
                                    let selected = self.spell_hover[tab].unwrap();
                                    if let Some(row) = rows.get(self.spell_first[tab] + selected) {
                                        if let Some(spell) =
                                            self.notify_spell_activation(row.definition.id)
                                        {
                                            activation = Some(spell);
                                            canceled = false;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(spell) = activation {
                            if self.begin_spell(commands, spell) && self.skin.is_some() {
                                // The target reuses an earlier selector slot, then starts its group.
                                self.target_frame = NativeTargetFrame::SpellQueued;
                            }
                        }
                    }
                }
                if let Some(skin) = &self.skin {
                    if canceled || !self.selecting_spell {
                        return;
                    }
                    skin.spell_panel(ui, scale, tab);
                }
                let first = self.spell_first[tab];
                ui.get_window_draw_list().with_clip_rect(
                    [root[0] + list[0] * scale, root[1] + list[1] * scale],
                    [root[0] + (list[2] - 16.) * scale, root[1] + list[3] * scale],
                    || {
                        for (index, row) in rows.iter().skip(first).take(5).enumerate() {
                            ui.set_cursor_pos([
                                list[0] * scale,
                                (list[1] + 4. + index as f32 * 19.) * scale,
                            ]);
                            let availability = self.spell_availability(commands, row.definition.id);
                            let enabled = self.spell_row_enabled(row.definition.id);
                            let _disabled = ui.begin_disabled(!enabled);
                            ui.invisible_button(
                                format!("##spell-{}", row.definition.id),
                                [186. * scale, 19. * scale],
                            );
                            let hovered = ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) && (0..186).contains(&mouse[0])
                                && (4..97).contains(&mouse[1]);
                            let color = if !enabled {
                                [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
                            } else {
                                [5. / 255., 5. / 255., 0., 1.]
                            };
                            for (text, position) in row
                                .columns()
                                .iter()
                                .zip(spell_selection::row_text_positions(index))
                            {
                                draw_spell_text(
                                    text,
                                    [root[0] + position[0] * scale, root[1] + position[1] * scale],
                                    scale,
                                    color,
                                );
                            }
                            if hovered && !enabled {
                                ui.tooltip(|| {
                                    ui.text(row.description());
                                    if let Err(reason) = availability {
                                        ui.text(format!("Unavailable: {reason:?}"));
                                    }
                                });
                            }
                        }
                    },
                );
                let pieces = self.spell_scroll[tab].pieces();
                if let Some(skin) = &self.skin {
                    if let Some(row) = self.spell_hover[tab].filter(|&row| {
                        rows.get(first + row)
                            .is_some_and(|row| self.spell_row_enabled(row.definition.id))
                    }) {
                        skin.spell_selection(ui, scale, row);
                    }
                    skin.spell_scroll(ui, scale, &pieces);
                } else {
                    for (image, rect) in pieces {
                        let screen = |point: [i32; 2]| {
                            [
                                root[0] + (list[0] + point[0] as f32) * scale,
                                root[1] + (list[1] + point[1] as f32) * scale,
                            ]
                        };
                        ui.get_window_draw_list()
                            .add_rect(
                                screen([rect[0], rect[1]]),
                                screen([rect[2], rect[3]]),
                                if image < 4 {
                                    [0.7, 0.7, 0.7, 1.]
                                } else {
                                    [0.3, 0.3, 0.3, 1.]
                                },
                            )
                            .filled(true)
                            .build();
                    }
                }
                for glyph in spell_selection::description_glyphs(&self.spell_description) {
                    draw_spell_text(
                        glyph.ch.encode_utf8(&mut [0; 4]),
                        [
                            root[0] + glyph.position[0] * scale,
                            root[1] + (glyph.position[1] - 16.) * scale,
                        ],
                        scale,
                        [0., 0., 0., 144. / 255.],
                    );
                }
            });
        if canceled {
            self.back();
        }
    }
}

pub(super) fn draw_spell_text(text: &str, position: [f32; 2], scale: f32, color: [f32; 4]) {
    unsafe {
        imgui::sys::ImDrawList_AddText_FontPtr(
            imgui::sys::igGetWindowDrawList(),
            imgui::sys::igGetFont(),
            16. * scale,
            imgui::sys::ImVec2 {
                x: position[0],
                y: position[1],
            },
            imgui::ImColor32::from_rgba_f32s(color[0], color[1], color[2], color[3]).to_bits(),
            text.as_ptr().cast(),
            text.as_ptr().add(text.len()).cast(),
            0.,
            std::ptr::null(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };

    fn check_fallback_spell_names(data: &StatsData) {
        let mut panel = BattleUi::default();
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        for (change, visible) in [
            (None, false),
            (Some((0, 0, true)), true),
            (Some((0, 0, false)), false),
            (Some((0, 301, true)), true),
            (Some((5, 301, true)), true),
            (Some((0, 301, false)), true),
            (Some((5, 301, false)), false),
        ] {
            if let Some((source, spell, show)) = change {
                panel.advance_spell_name(
                    source,
                    spell,
                    super::super::spell_name::SpellNameStep {
                        show,
                        hide: !show,
                        finished: !show,
                    },
                );
            }
            panel.draw_spell_names(context.frame(), Some(data));
            assert_eq!(context.render().total_vtx_count > 0, visible);
            assert!(panel.skin.is_none());
            assert!(panel.spell_data.is_none());
            assert!(panel.selected_source().is_none());
        }
    }

    #[test]
    fn fallback_spell_names_use_casting_data_without_enabling_player_spells() {
        let (data, _) = spell_commands();
        check_fallback_spell_names(&data);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH; captions only, no PAL3A artwork"]
    fn shipped_family_spell_captions_remain_visible_without_native_artwork() {
        use crate::{
            GameType,
            openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory},
        };
        for (game, variable) in [
            (GameType::PAL3, "PAL3_ASSET_PATH"),
            (GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let assets = AssetManager::new_for_game(
                Rc::new(UnusedFactory),
                Rc::new(packfs::init_virtual_fs(
                    std::env::var(variable).unwrap(),
                    None,
                )),
                game,
            );
            check_fallback_spell_names(&assets.stats_data());
        }
    }

    fn commands(unsupported: bool) -> BattleCommands {
        let actor = || {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: 10000,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.normal_attack = 924;
            actor
        };
        let mut actors = std::array::from_fn(|_| None);
        let mut player = actor();
        player.magic_sword = unsupported;
        actors[0] = Some(player);
        actors[5] = Some(actor());
        BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0))
    }

    fn spell_commands() -> (Rc<StatsData>, BattleCommands) {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;
        let definitions: Vec<_> = [(301, 3), (331, 4), (332, 4)]
            .into_iter()
            .map(|(id, target_mode)| {
                let mut spell = MagicDefinition {
                    id,
                    kind: 2,
                    target_mode,
                    mp_cost: 20,
                    prerequisite: -1,
                    usable_by: [true; 5],
                    elements: [false, false, true, false, false],
                    name: format!("spell-{id}"),
                    description: format!("heading$effect-{id}"),
                    ..Default::default()
                };
                spell.resource_amounts[0] = -25;
                if id == 332 {
                    spell.conditions[0] = 1;
                }
                spell
            })
            .collect();
        let data = Rc::new(test_data_with_magic(&definitions));
        let original = commands(false);
        let mut actors = std::array::from_fn(|slot| original.battle().actor(slot).cloned());
        actors[8] = actors[5].clone();
        actors[0].as_mut().unwrap().vitals.current.mp = 100;
        actors[0].as_mut().unwrap().vitals.maximum.mp = 100;
        let mut magic = MagicState::default();
        magic.learn(0, 331, &data);
        magic.learn(0, 332, &data);
        (
            data,
            BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
            ),
        )
    }

    fn scrolling_spell_commands() -> (Rc<StatsData>, BattleCommands) {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        let (data, original) = spell_commands();
        let definitions: Vec<_> = (301..309)
            .map(|id| {
                let mut definition = data.magic(301).unwrap().clone();
                definition.id = id;
                definition.name = format!("spell-{id}");
                definition.description = format!("heading$effect-{id}");
                if id == 308 {
                    definition.conditions[0] = 1;
                }
                definition
            })
            .collect();
        let data = Rc::new(test_data_with_magic(&definitions));
        let mut magic = MagicState::default();
        for definition in definitions {
            assert!(magic.learn(0, definition.id, &data));
        }
        let actors = std::array::from_fn(|slot| original.battle().actor(slot).cloned());
        (
            data,
            BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
            ),
        )
    }

    #[test]
    fn spell_tab_restores_retained_scrolled_description_without_admitting_a_cast() {
        let (data, commands) = scrolling_spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data.clone());
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        let groups = spell_selection::rows(&data, commands.battle().party_magic().unwrap(), 0);
        panel.spell_first[3] = 2;
        panel.spell_hover[3] = Some(1);
        panel.select_spell_tab(&commands, &groups, 3);
        assert_eq!(panel.spell_description, "effect-304");
        assert!(panel.selecting_spell && panel.pending.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        assert!(panel.take_audio().is_empty());

        panel.spell_first[3] = 3;
        panel.spell_hover[3] = Some(4);
        panel.select_spell_tab(&commands, &groups, 3);
        assert!(
            panel.spell_description.is_empty(),
            "unsupported retained row"
        );
        panel.spell_first[3] = 8;
        panel.select_spell_tab(&commands, &groups, 3);
        assert!(panel.spell_description.is_empty(), "stale retained row");
        panel.select_spell_tab(&commands, &groups, 0);
        assert!(panel.spell_description.is_empty(), "empty group");
    }

    #[test]
    fn spell_parent_cancel_yields_to_later_activation_or_navigation_not_disabled_rows() {
        for (clicked, keys, row, mp, selecting_spell, spell) in [
            (false, [false; 3], 0usize, 100, false, None),
            (false, [false; 3], 1, 100, true, None),
            (false, [false; 3], 1, 0, true, None),
            (true, [false; 3], 0, 100, false, Some(301)),
            (true, [false, true, false], 0, 100, true, None),
            (false, [false, true, true], 0, 100, false, Some(302)),
            (true, [false; 3], 7, 100, false, None),
        ] {
            let (data, mut commands) = scrolling_spell_commands();
            let mut panel = BattleUi::default();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([141., 366.]);
            for _ in 0..2 {
                panel.draw_spell_menu(
                    context.frame(),
                    &commands,
                    [false; 3],
                    Some(spell_selection::SpellMouseInput {
                        clicked: false,
                        first_clicked: false,
                        held: false,
                    }),
                    false,
                );
                context.render();
            }
            let first = row.saturating_sub(4);
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap()
                .vitals
                .current
                .mp = mp;
            panel.spell_first[3] = first;
            panel.spell_scroll[3].first = first;
            context
                .io_mut()
                .add_mouse_pos_event([141., 366. + (row - first) as f32 * 19.]);
            panel.draw_spell_menu(
                context.frame(),
                &commands,
                keys,
                Some(spell_selection::SpellMouseInput {
                    clicked,
                    first_clicked: clicked,
                    held: clicked,
                }),
                true,
            );
            context.render();
            assert_eq!(panel.selecting_spell, selecting_spell);
            assert_eq!(panel.spell, spell);
            assert_eq!(panel.selected_source(), Some(0));
            assert!(panel.pending.is_none());
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, mp);
            assert!(commands.ready_actors().any(|slot| slot == 0));
        }
    }

    #[test]
    fn newly_shown_spell_root_paints_without_receiving_global_input() {
        let (data, commands) = scrolling_spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.io_mut().config_input_trickle_event_queue = false;
        context.fonts().build_rgba32_texture();
        for _ in 0..2 {
            context.io_mut().add_mouse_pos_event([141., 366.]);
            context.io_mut().add_mouse_wheel_event([0., -1.]);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, true);
            panel.draw_spell_menu(context.frame(), &commands, [true; 3], None, false);
            assert!(context.render().total_vtx_count > 0);
            assert!(panel.selecting_spell);
            assert!(panel.spell.is_none());
            assert_eq!(panel.spell_first[3], 0);
            assert_eq!(panel.spell_scroll[3].first, 0);
            assert!(panel.spell_hover[3].is_none());
            assert!(panel.spell_description.is_empty());
        }
    }

    fn check_spell_input_mailbox(
        skin: Option<Rc<BattleUiSkin>>,
        size: [f32; 2],
        case: &serde_json::Value,
    ) {
        let (data, commands) = scrolling_spell_commands();
        let mut panel = BattleUi::default();
        if let Some(skin) = skin {
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            panel.set_skin(skin, &commands, &models).unwrap();
        }
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.io_mut().config_input_trickle_event_queue = false;
        context.fonts().build_rgba32_texture();
        context.io_mut().add_mouse_pos_event([size[0] - 10., 20.]);
        for _ in 0..2 {
            panel.draw_spell_menu(
                context.frame(),
                &commands,
                [false; 3],
                Some(spell_selection::SpellMouseInput {
                    clicked: false,
                    first_clicked: false,
                    held: false,
                }),
                false,
            );
            context.render();
        }
        let first = case["first"].as_u64().unwrap() as usize;
        let row = case["row"].as_u64().unwrap() as usize;
        panel.spell_first[3] = first;
        panel.spell_scroll[3].first = first;
        panel.spell_hover[3] = Some(row);
        let mut description = format!("effect-{}", 301 + first + row);
        panel.spell_description = description.clone();
        panel.take_audio();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        context.io_mut().add_mouse_pos_event([
            (canvas[0] + 2. * scale).floor() + 139.5 * scale,
            (canvas[1] + 278. * scale).floor() + (88.5 + row as f32 * 19.) * scale,
        ]);
        let keys = ["up", "down", "confirm"].map(|key| {
            case["block_keys"] != true
                && case["keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value == key)
        });
        let clicked = case["mouse_click"] == true;
        panel.draw_spell_menu(
            context.frame(),
            &commands,
            keys,
            Some(spell_selection::SpellMouseInput {
                clicked,
                first_clicked: clicked,
                held: clicked,
            }),
            false,
        );
        context.render();
        for event in case["events"].as_array().unwrap() {
            if event["flags"] == 1 {
                description = format!("effect-{}", 301 + event["value"].as_u64().unwrap());
            }
        }
        let spell = (case["queued"] == true && case["mailbox"][2] == 0)
            .then(|| 301 + case["mailbox"][1].as_u64().unwrap() as u32);
        assert_eq!(panel.spell, spell, "{size:?}: {case}");
        assert_eq!(panel.selecting_spell, spell.is_none(), "{case}");
        assert_eq!(panel.selecting_target, spell.is_some(), "{case}");
        assert_eq!(panel.spell_description, description, "{case}");
        assert_eq!(
            panel.spell_first[3],
            case["after_first"].as_u64().unwrap() as usize,
            "{case}"
        );
        assert_eq!(
            panel.spell_hover[3],
            Some(case["after_row"].as_u64().unwrap() as usize),
            "{case}"
        );
        assert_eq!(
            panel
                .take_audio()
                .iter()
                .map(|cue| cue.name.as_str())
                .collect::<Vec<_>>(),
            if panel.skin.is_some() {
                case["audio"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cue| cue["name"].as_str().unwrap())
                    .collect::<Vec<_>>()
            } else {
                vec![]
            },
            "{case}"
        );
        assert!(panel.pending.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        for id in 301..309 {
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(0, id)
                    .unwrap()
                    .uses,
                0
            );
        }
    }

    #[test]
    fn spell_mouse_and_keyboard_commit_only_the_last_enabled_notification() {
        for (first, row, keys, selected, description, spell) in [
            (0, 0, vec!["down"], 1, 302, None),
            (0, 0, vec!["down", "confirm"], 1, 302, Some(302)),
            (0, 2, vec!["up", "down", "confirm"], 1, 302, Some(302)),
            (3, 3, vec!["down", "confirm"], 4, 307, Some(307)),
        ] {
            check_spell_input_mailbox(
                None,
                [800., 600.],
                &serde_json::json!({
                    "first": first, "row": row, "keys": keys, "mouse_click": true,
                    "block_keys": false, "after_first": first, "after_row": selected,
                    "queued": true,
                    "mailbox": [0, spell.unwrap_or(301) - 301, if spell.is_some() { 0 } else { 1 }],
                    "events": [{"flags": 1, "value": description - 301}],
                    "audio": []
                }),
            );
        }
    }

    fn check_spell_scrolling(skin: Option<Rc<BattleUiSkin>>, size: [f32; 2]) {
        let (data, commands) = scrolling_spell_commands();
        let mut panel = BattleUi::default();
        if let Some(skin) = skin {
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            panel.set_skin(skin, &commands, &models).unwrap();
        }
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.io_mut().config_input_trickle_event_queue = false;
        context.fonts().build_rgba32_texture();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let root = [
            (canvas[0] + 2. * scale).floor(),
            (canvas[1] + 278. * scale).floor(),
        ];
        let point = |x: f32, y: f32| [root[0] + x * scale, root[1] + y * scale];
        context.io_mut().add_mouse_pos_event([size[0] - 10., 20.]);
        for _ in 0..2 {
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        context.io_mut().add_mouse_pos_event(point(139., 108.));
        context.io_mut().add_mouse_wheel_event([0., -1.]);
        panel.draw(context.frame(), &commands, &names);
        context.render();
        assert_eq!(panel.spell_scroll[3].first, 1);
        assert_eq!(
            panel.spell_first[3], 0,
            "unselected origin must reject scroll"
        );
        assert_eq!(panel.spell_description, "effect-302");
        assert!(panel.open_spells(&commands));
        context.io_mut().add_mouse_pos_event(point(139., 108.));
        for _ in 0..2 {
            panel.draw(context.frame(), &commands, &names);
            let draw = context.render();
            if panel.skin.is_some() && panel.spell_hover[3].is_some() {
                for (rect, uv, color) in [
                    (
                        [45.5, 101., 223.5, 118.],
                        [0., 0.484375, 1., 1.],
                        [168, 168, 168, 200],
                    ),
                    (
                        [220., 92., 246., 122.],
                        [0., 0.078125, 0.796875, 1.],
                        [255; 4],
                    ),
                ] {
                    let positions = [
                        point(rect[0], rect[1]),
                        point(rect[2], rect[1]),
                        point(rect[2], rect[3]),
                        point(rect[0], rect[3]),
                    ];
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    assert!(
                        draw.draw_lists()
                            .any(|list| list.vtx_buffer().windows(4).any(|vertices| {
                                vertices.iter().zip(positions).zip(uvs).all(
                                    |((vertex, pos), uv)| {
                                        vertex.pos == pos && vertex.uv == uv && vertex.col == color
                                    },
                                )
                            })),
                        "native spell artwork at {size:?}: {rect:?}"
                    );
                }
            }
        }
        assert_eq!(panel.spell_description, "effect-302");
        context.io_mut().add_mouse_wheel_event([0., -3.]);
        panel.draw(context.frame(), &commands, &names);
        context.render();
        assert_eq!(panel.spell_scroll[3].first, 3);
        assert_eq!(panel.spell_description, "effect-305");
        context.io_mut().add_mouse_pos_event(point(229., 86.));
        for (down, expected) in [(false, 3), (true, 3), (false, 2), (false, 2)] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert_eq!(panel.spell_scroll[3].first, expected);
            assert_eq!(panel.spell_hover[3], Some(1), "scrollbar lost selected row");
            assert_eq!(
                panel.spell_description,
                format!("effect-{}", 302 + expected)
            );
            assert!(panel.pending.is_none());
        }
        assert_eq!(panel.spell_scroll[3].first, 2);
        assert_eq!(panel.spell_first[3], 2);
        context.io_mut().add_mouse_pos_event([size[0] - 10., 20.]);
        context.io_mut().add_mouse_wheel_event([0., 3.]);
        panel.draw(context.frame(), &commands, &names);
        context.render();
        assert_eq!(panel.spell_scroll[3].first, 2, "wheel outside list");
        assert_eq!(panel.spell_description, "effect-304");
        for (x, tab) in [(50., 0), (146., 3)] {
            context.io_mut().add_mouse_pos_event(point(x, 43.));
            for down in [false, true, false] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert_eq!(panel.spell_tabs[0], tab);
        }
        assert_eq!(panel.spell_scroll[3].first, 2);
        context.io_mut().add_mouse_pos_event(point(100., 176.));
        for down in [false, true, false] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        assert!(
            panel.selecting_spell,
            "clipped last-row edge accepted a click"
        );
        assert!(panel.spell.is_none());
        for _ in 0..8 {
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        context.io_mut().add_mouse_pos_event(point(100., 167.));
        for down in [false, true, false] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        assert_eq!(panel.spell, Some(307));
        assert!(panel.selecting_target);
        assert!(panel.pending.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        panel.back();
        assert!(panel.selecting_spell);
        assert_eq!(panel.spell_scroll[3].first, 0, "menu reentry rebuilds rows");
        assert_eq!(panel.spell_first[3], 0);
        context.io_mut().add_mouse_pos_event(point(100., 167.));
        for _ in 0..2 {
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        assert_eq!(panel.spell_description, "effect-305");
        context.io_mut().add_mouse_pos_event(point(229., 166.));
        for expected in 1..=3 {
            for down in [false, true, false] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                if expected == 3 && panel.spell_scroll[3].first == 3 && panel.skin.is_some() {
                    assert!(
                        !draw.draw_lists().any(|list| list
                            .vtx_buffer()
                            .iter()
                            .any(|vertex| vertex.col == [168, 168, 168, 200])),
                        "disabled scrolled row retained its enabled selection artwork"
                    );
                }
            }
            assert_eq!(panel.spell_scroll[3].first, expected);
            assert_eq!(panel.spell_hover[3], Some(4));
            assert_eq!(
                panel.spell_description,
                format!("effect-{}", (305 + expected).min(307)),
                "disabled row must retain the last successful description"
            );
        }
        assert!(panel.selecting_spell);
        assert!(panel.pending.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
    }

    #[test]
    fn spell_list_wheel_arrows_tabs_and_scrolled_activation_preserve_deferred_costs() {
        check_spell_scrolling(None, [800., 600.]);
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_LIST_INPUT_ORACLE from local original executable"]
    fn original_coupled_spell_list_pointer_sequences_match_owned_ui_feedback() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_LIST_INPUT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["pointer_sequences"].as_array().unwrap() {
            let (data, commands) = scrolling_spell_commands();
            let mut panel = BattleUi::default();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([790., 20.]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            let hovered = case["initial_hovered"].as_i64().unwrap();
            panel.spell_hover[3] = usize::try_from(hovered).ok();
            let mut description = panel.spell_hover[3]
                .map(|row| format!("effect-{}", 301 + row))
                .unwrap_or_default();
            panel.spell_description = description.clone();
            for step in case["steps"].as_array().unwrap() {
                context.io_mut().add_mouse_pos_event([
                    41. + step["mouse"][0].as_f64().unwrap() as f32,
                    356. + step["mouse"][1].as_f64().unwrap() as f32,
                ]);
                context
                    .io_mut()
                    .add_mouse_wheel_event([0., step["wheel"].as_f64().unwrap() as f32 / 120.]);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, step["flags"] == 1);
                panel.draw_spell_menu(
                    context.frame(),
                    &commands,
                    [false; 3],
                    Some(spell_selection::SpellMouseInput {
                        clicked: step["edge"] == 1,
                        first_clicked: step["edge"] == 1 && step["flags"] == 1,
                        held: step["flags"] == 1,
                    }),
                    false,
                );
                context.render();
                for event in step["events"].as_array().unwrap() {
                    if event[0] == 1006 {
                        if let Some(row @ 0..=6) = event[2].as_u64() {
                            description = format!("effect-{}", 301 + row);
                        }
                    }
                }
                assert_eq!(
                    panel.spell_first[3],
                    step["first"].as_u64().unwrap() as usize,
                    "{case}: {step}"
                );
                assert_eq!(
                    panel.spell_scroll[3].first,
                    step["scrollbar"]["value"].as_u64().unwrap() as usize,
                    "{case}: {step}"
                );
                assert_eq!(
                    panel.spell_hover[3],
                    usize::try_from(step["hovered"].as_i64().unwrap()).ok(),
                    "{case}: {step}"
                );
                assert_eq!(panel.spell_description, description, "{case}: {step}");
                assert!(panel.selecting_spell);
                assert!(panel.pending.is_none());
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            }
        }
    }

    #[test]
    fn spell_mouse_delays_held_tab_clicks_and_discards_hidden_or_modal_edges() {
        let (data, commands) = spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data);
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.io_mut().config_input_trickle_event_queue = false;
        context.fonts().build_rgba32_texture();
        context.io_mut().add_mouse_pos_event([146., 314.]);
        for down in [true, true] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        for (down, selected) in [(true, 0), (false, 0), (true, 0), (true, 3), (true, 3)] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert_eq!(panel.spell_tabs[0], selected);
            assert!(panel.pending.is_none() && panel.selecting_spell);
        }
        panel.spell_tabs[0] = 0;
        for (down, open, close) in [
            (false, false, false),
            (false, true, false),
            (true, false, false),
            (true, false, false),
            (true, false, true),
            (true, false, false),
        ] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            if open {
                ui.open_popup("spell-input-blocker");
            }
            ui.modal_popup("spell-input-blocker", || {
                ui.text("blocked");
                if close {
                    ui.close_current_popup();
                }
            });
            panel.draw(ui, &commands, &names);
            context.render();
            assert_eq!(panel.spell_tabs[0], 0);
            assert!(panel.pending.is_none() && panel.selecting_spell);
        }
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
    }

    #[test]
    fn spell_keys_delay_navigation_allow_mouse_overwrite_and_defer_casting() {
        let (data, commands) = scrolling_spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.io_mut().config_input_trickle_event_queue = false;
        context.fonts().build_rgba32_texture();
        context.io_mut().add_mouse_pos_event([790., 20.]);
        for _ in 0..2 {
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        context.io_mut().add_mouse_pos_event([141., 366.]);
        for (down, selected) in [
            (false, 0),
            (false, 0),
            (true, 0),
            (true, 1),
            (true, 0),
            (false, 0),
            (false, 0),
        ] {
            context.io_mut().add_key_event(imgui::Key::DownArrow, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert_eq!(panel.spell_hover[3], Some(selected));
            assert_eq!(
                panel.spell_description,
                format!("effect-{}", 301 + selected)
            );
            assert!(panel.selecting_spell);
            assert!(panel.pending.is_none());
        }
        for down in [true, false, false] {
            context.io_mut().add_key_event(imgui::Key::Space, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(
                panel.selecting_spell,
                "Space is not native list confirmation"
            );
        }
        context.io_mut().add_mouse_pos_event([231., 364.]);
        for down in [true, true, false, false] {
            context.io_mut().add_key_event(imgui::Key::Enter, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.selecting_spell, "scrollbar must consume the key edge");
        }
        context.io_mut().add_mouse_pos_event([141., 366.]);
        for down in [true, true, false, false] {
            context.io_mut().add_key_event(imgui::Key::Enter, down);
            let ui = context.frame();
            panel.draw(ui, &commands, &names);
            ui.window("other keyboard owner")
                .position([500., 20.], Condition::Always)
                .size([200., 100.], Condition::Always)
                .build(|| ui.text("keyboard owner"));
            context.render();
            assert!(panel.selecting_spell, "unfocused list must not confirm");
        }
        context.io_mut().add_mouse_pos_event([12., 290.]);
        for down in [false, true, false] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        context.io_mut().add_mouse_pos_event([141., 366.]);
        context.io_mut().add_key_event(imgui::Key::Enter, true);
        panel.draw(context.frame(), &commands, &names);
        context.render();
        assert!(
            panel.selecting_spell,
            "confirmation fired before its native edge"
        );
        panel.draw(context.frame(), &commands, &names);
        context.render();
        assert_eq!(panel.spell, Some(301));
        assert!(panel.selecting_target);
        assert!(panel.pending.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PHYSICAL_KEYS_ORACLE from local original executable"]
    fn original_physical_spell_key_sequences_match_owned_menu() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_KEYS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["sequences"].as_array().unwrap() {
            let (data, commands) = scrolling_spell_commands();
            let mut panel = BattleUi::default();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([790., 20.]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            let first = case["initial_first"].as_u64().unwrap() as usize;
            let selected = case["initial_hovered"].as_u64().unwrap() as usize;
            panel.spell_scroll[3].update(8, [100, 30], -(first as i32) * 120, false, false, 0.);
            panel.spell_first[3] = first;
            panel.spell_hover[3] = Some(selected);
            let mut description = format!("effect-{}", (301 + first + selected).min(307));
            panel.spell_description = description.clone();
            for step in case["steps"].as_array().unwrap() {
                context.io_mut().add_mouse_pos_event([
                    41. + step["mouse"][0].as_f64().unwrap() as f32,
                    356. + step["mouse"][1].as_f64().unwrap() as f32,
                ]);
                for (scan, key) in [
                    (0xc8, imgui::Key::UpArrow),
                    (0xd0, imgui::Key::DownArrow),
                    (0x1c, imgui::Key::Enter),
                ] {
                    context.io_mut().add_key_event(
                        key,
                        step["pressed"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|pressed| *pressed == scan),
                    );
                }
                panel.draw(context.frame(), &commands, &names);
                context.render();
                let mut activation = None;
                for event in step["events"].as_array().unwrap() {
                    if let Some(row @ 0..=6) = event[2].as_u64() {
                        if event[0] == 1006 {
                            description = format!("effect-{}", 301 + row);
                        }
                        if event[0] == 1007 {
                            activation = Some(301 + row as u32);
                        }
                    }
                }
                assert_eq!(
                    panel.spell_first[3],
                    step["first"].as_u64().unwrap() as usize,
                    "{step}"
                );
                assert_eq!(
                    panel.spell_scroll[3].first,
                    step["scrollbar"]["value"].as_u64().unwrap() as usize,
                    "{step}"
                );
                let pieces: Vec<_> = step["images"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|image| {
                        (
                            image["image"].as_u64().unwrap() as usize,
                            std::array::from_fn(|i| image["rect"][i].as_i64().unwrap() as i32),
                        )
                    })
                    .collect();
                assert_eq!(panel.spell_scroll[3].pieces(), pieces, "{step}");
                assert_eq!(
                    panel.spell_hover[3],
                    usize::try_from(step["hovered"].as_i64().unwrap()).ok(),
                    "{step}"
                );
                assert_eq!(panel.spell_description, description, "{step}");
                assert_eq!(panel.spell, activation, "{step}");
                assert!(panel.pending.is_none());
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
                if activation.is_some() {
                    assert!(panel.selecting_target);
                    break;
                }
                assert!(panel.selecting_spell);
            }
        }
    }

    #[test]
    fn spell_text_renders_at_native_sixteen_pixels_instead_of_the_ui_font_size() {
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        for scale in [1., 1.5, 2.] {
            let ui = context.frame();
            let (min, max) = unsafe {
                let font = imgui::sys::igGetFont();
                let glyph = &*imgui::sys::ImFont_FindGlyph(font, b'M' as _);
                let factor = 16. * scale / (*font).FontSize;
                (
                    [100. + glyph.X0 * factor, 100. + glyph.Y0 * factor],
                    [100. + glyph.X1 * factor, 100. + glyph.Y1 * factor],
                )
            };
            ui.window("spell text pixel test")
                .position([0., 0.], Condition::Always)
                .size([400., 400.], Condition::Always)
                .build(|| draw_spell_text("M", [100., 100.], scale, [1., 0., 1., 1.]));
            let expected = [min, [max[0], min[1]], max, [min[0], max[1]]];
            assert!(
                context
                    .render()
                    .draw_lists()
                    .any(|list| list.vtx_buffer().windows(4).any(|vertices| vertices
                        .iter()
                        .zip(expected)
                        .all(|(vertex, point)| vertex.col == [255, 0, 255, 255]
                            && vertex
                                .pos
                                .into_iter()
                                .zip(point)
                                .all(|(a, b)| (a - b).abs() < 0.0001)))),
                "native font scale {scale}",
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PALETTE_ORACLE from local original executable"]
    fn original_spell_row_colors_match_rendered_glyphs_in_both_native_formats() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PALETTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let (data, commands) = spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        for case in native["cases"].as_array().unwrap() {
            panel.draw(context.frame(), &commands, &names);
            let draw = context.render();
            for glyph in case["draws"].as_array().unwrap() {
                let argb = u32::from_str_radix(
                    glyph["color"].as_str().unwrap().trim_start_matches("0x"),
                    16,
                )
                .unwrap();
                let color = [
                    (argb >> 16) as u8,
                    (argb >> 8) as u8,
                    argb as u8,
                    (argb >> 24) as u8,
                ];
                let x = glyph["baseline"][0].as_f64().unwrap() as f32;
                let y = glyph["baseline"][1].as_f64().unwrap() as f32;
                assert!(
                    draw.draw_lists()
                        .any(|list| list.vtx_buffer().iter().any(|vertex| {
                            vertex.col == color
                                && vertex.pos[0] >= x
                                && vertex.pos[0] < x + 32.
                                && vertex.pos[1] >= y - 16.
                                && vertex.pos[1] <= y
                        })),
                    "format {} native glyph {glyph}",
                    case["mode"]
                );
            }
        }
    }

    #[test]
    fn spell_row_availability_survives_resource_changes_but_admission_stays_fresh() {
        for (initial, current, retained, reopened) in [(100, 0, true, false), (0, 100, false, true)]
        {
            let (data, mut commands) = spell_commands();
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap()
                .vitals
                .current
                .mp = initial;
            let mut panel = BattleUi::default();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap()
                .vitals
                .current
                .mp = current;
            assert_eq!(panel.notify_spell_activation(301).is_some(), retained);
            assert!(!panel.begin_spell(&commands, 301));
            assert!(panel.pending.is_none());
            assert!(panel.open_spells(&commands));
            assert_eq!(panel.notify_spell_activation(301).is_some(), reopened);
            assert_eq!(panel.begin_spell(&commands, 301), reopened);
            assert_eq!(
                commands.battle().actor(0).unwrap().vitals.current.mp,
                current
            );
            assert_eq!(commands.battle().rng().draws(), 0);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_ROW_LIFETIME_ORACLE"]
    fn shipped_spell_rows_retain_native_availability_until_menu_reentry() {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_ROW_LIFETIME_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["source"] == 0)
        {
            assert_eq!(case["spell"], 301);
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let (_, mut commands) = spell_commands();
                let mut panel = BattleUi::default();
                panel.enable_player_spells(assets.stats_data());
                panel.skin = Some(skin.clone());
                commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(0)
                    .unwrap()
                    .vitals
                    .current
                    .mp = case["initial_mp"].as_i64().unwrap() as i32;
                assert!(panel.select_source(&commands, 0));
                assert!(panel.open_spells(&commands));
                panel.spell_tabs[0] = 3;
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.fonts().build_rgba32_texture();
                let font = context.fonts().tex_id;
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                context
                    .io_mut()
                    .add_mouse_pos_event([origin[0] + 62. * scale, origin[1] + 369. * scale]);
                for (phase, enabled) in [
                    (0, case["groups"][3][0]["enabled"].as_bool().unwrap()),
                    (1, case["retained"][3][0].as_bool().unwrap()),
                    (2, case["reopened"][3][0].as_bool().unwrap()),
                ] {
                    if phase > 0 {
                        commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(0)
                            .unwrap()
                            .vitals
                            .current
                            .mp = case["current_mp"].as_i64().unwrap() as i32;
                    }
                    if phase == 2 {
                        assert!(panel.open_spells(&commands));
                    }
                    panel.spell_description = "retained".into();
                    // Each phase supplies a fresh hover, like the native injected notification.
                    panel.spell_hover[3] = None;
                    for _ in 0..2 {
                        panel.draw_spell_menu(
                            context.frame(),
                            &commands,
                            [false; 3],
                            Some(spell_selection::SpellMouseInput {
                                clicked: false,
                                first_clicked: false,
                                held: false,
                            }),
                            false,
                        );
                        let draw = context.render();
                        let color = if enabled {
                            [5, 5, 0, 255]
                        } else {
                            [64, 64, 60, 200]
                        };
                        assert!(
                            draw.draw_lists()
                                .any(|list| list.vtx_buffer().iter().any(|vertex| {
                                    let point = [
                                        (vertex.pos[0] - origin[0]) / scale,
                                        (vertex.pos[1] - origin[1]) / scale,
                                    ];
                                    vertex.col == color
                                        && (51. ..225.).contains(&point[0])
                                        && (360. ..379.).contains(&point[1])
                                })),
                            "{case} phase{phase} size{size:?}"
                        );
                        assert!(draw.draw_lists().any(|list| list.commands().any(|command| {
                            matches!(command, imgui::DrawCmd::Elements { cmd_params, .. }
                                if cmd_params.texture_id != font)
                        })));
                    }
                    assert_eq!(panel.spell_hover[3], enabled.then_some(0));
                    let mp = commands.battle().actor(0).unwrap().vitals.current.mp;
                    assert_eq!(panel.spell_description != "retained", enabled && mp > 0);
                    if phase != 2 {
                        assert_eq!(
                            enabled,
                            case["widget_inputs"][0]["queued"].as_bool().unwrap()
                        );
                    }
                    panel.draw_spell_menu(
                        context.frame(),
                        &commands,
                        [false; 3],
                        Some(spell_selection::SpellMouseInput {
                            clicked: true,
                            first_clicked: true,
                            held: true,
                        }),
                        false,
                    );
                    context.render();
                    assert_eq!(panel.take_audio().len(), usize::from(enabled));
                    assert_eq!(panel.selecting_target, enabled && mp > 0);
                    panel.selecting_spell = true;
                    panel.selecting_target = false;
                    assert!(panel.pending.is_none());
                    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, mp);
                    assert_eq!(commands.battle().rng().draws(), 0);
                }
            }
        }
    }

    #[test]
    fn spell_hover_keeps_description_until_tab_or_menu_reentry_without_charging() {
        let (data, mut commands) = spell_commands();
        let mut panel = BattleUi::default();
        panel.enable_player_spells(data);
        assert!(panel.select_source(&commands, 0));
        assert!(panel.open_spells(&commands));
        panel.spell_tabs[0] = 3;
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for point in [[62., 369.], [62., 407.], [62., 447.], [700., 250.]] {
            context.io_mut().add_mouse_pos_event(point);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                for color in [[5, 5, 0, 255], [64, 64, 60, 200]] {
                    assert!(
                        draw.draw_lists()
                            .any(|list| list.vtx_buffer().iter().any(|vertex| {
                                vertex.col == color
                                    && vertex.pos[0] >= 51.
                                    && vertex.pos[0] < 225.
                                    && vertex.pos[1] >= 360.
                                    && vertex.pos[1] < 453.
                            }))
                    );
                }
            }
            assert_eq!(panel.spell_description, "effect-301", "{point:?}");
            assert!(panel.pending.is_none());
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(
                panel.spell_hover[3],
                if point[0] < 100. && point[1] < 440. {
                    Some(0)
                } else {
                    None
                },
            );
        }
        for (mp, point, expected) in [
            (0, [62., 388.], "effect-301"),
            (100, [62., 388.], "effect-301"),
            (100, [62., 369.], "effect-301"),
            (100, [62., 388.], "effect-331"),
        ] {
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap()
                .vitals
                .current
                .mp = mp;
            context.io_mut().add_mouse_pos_event(point);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert_eq!(panel.spell_description, expected);
            assert!(panel.pending.is_none());
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, mp);
            assert_eq!(commands.battle().rng().draws(), 0);
        }
        context.io_mut().add_mouse_pos_event([50., 314.]);
        for down in [false, true, false] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw(context.frame(), &commands, &names);
            context.render();
        }
        assert_eq!(panel.spell_tabs[0], 0);
        assert!(panel.spell_description.is_empty());
        panel.spell_description = "old".into();
        assert!(panel.begin_spell(&commands, 301));
        panel.back();
        assert!(panel.spell_description.is_empty());
        panel.spell_description = "old".into();
        panel.back();
        assert!(panel.open_spells(&commands));
        assert!(panel.spell_description.is_empty());
    }

    #[test]
    fn spell_selection_cancels_one_level_and_defers_costs_and_group_masks() {
        let (data, mut commands) = spell_commands();
        let mut ui = BattleUi::default();
        assert!(ui.select_source(&commands, 0));
        assert!(!ui.open_spells(&commands));
        ui.enable_player_spells(data);
        assert!(ui.open_spells(&commands));
        assert!(
            !ui.begin_spell(&commands, 332),
            "unsupported poison stays disabled"
        );
        assert!(ui.begin_spell(&commands, 331));
        assert!(!ui.choose_target(&commands, 0));
        assert!(ui.choose_target(&commands, 8));
        ui.back();
        assert!(ui.selecting_spell);
        assert!(ui.pending.is_none());
        assert!(commands.ready_actors().any(|slot| slot == 0));
        assert!(ui.begin_spell(&commands, 301));
        ui.back();
        ui.back();
        assert_eq!(ui.selected_source(), Some(0));
        assert!(!ui.selecting_spell);
        assert!(ui.open_spells(&commands));
        assert!(ui.begin_spell(&commands, 331));
        assert!(ui.choose_target(&commands, 5));
        let mask = std::array::from_fn(|slot| [5, 8].contains(&slot));
        assert_eq!(
            ui.pending,
            Some(BattleUiCommand::Spell {
                source: 0,
                spell: 331,
                targets: SpellTargets::Group(mask),
            })
        );
        assert!(!ui.choose_target(&commands, 8));
        let id = ui.apply_pending(&mut commands).unwrap().unwrap();
        assert_eq!(commands.spell_action(id), Ok((0, 331)));
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        assert_eq!(
            commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(0, 331)
                .unwrap()
                .uses,
            0
        );
        assert!(!ui.is_open());
        assert_eq!(ui.apply_pending(&mut commands), Ok(None));
    }

    #[test]
    fn deferred_spell_rechecks_capabilities_ownership_and_target_mask_atomically() {
        for change in [
            "equipment",
            "ownership",
            "invulnerable",
            "removed",
            "disabled",
        ] {
            let (data, commands) = spell_commands();
            let mut ui = BattleUi::default();
            ui.enable_player_spells(data);
            assert!(ui.select_source(&commands, 0));
            assert!(ui.open_spells(&commands));
            assert!(ui.begin_spell(&commands, 331));
            assert!(ui.choose_target(&commands, 8));
            let mut actors = std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
            match change {
                "equipment" => actors[0].as_mut().unwrap().unsupported_equipment = true,
                "invulnerable" | "removed" | "disabled" => {
                    for slot in [5, 8] {
                        let target = actors[slot].as_mut().unwrap();
                        match change {
                            "invulnerable" => target.vitals.invulnerable = true,
                            "removed" => target.vitals.removed = true,
                            _ => target.vitals.enabled = false,
                        }
                    }
                }
                _ => {}
            }
            let magic = if change == "ownership" {
                Default::default()
            } else {
                commands.battle().party_magic().unwrap().clone()
            };
            let mut changed = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
            );
            let before = changed.battle().party_magic().unwrap().clone();
            assert!(ui.apply_pending(&mut changed).is_err(), "{change}");
            assert_eq!(changed.battle().party_magic(), Some(&before));
            assert_eq!(changed.battle().rng().draws(), 0);
            assert_eq!(changed.battle().actor(5).unwrap().vitals.current.hp, 10000);
            assert!(changed.ready_actors().any(|slot| slot == 0));
            assert!(!ui.is_open());
        }
    }

    #[test]
    fn deferred_spell_mp_loss_keeps_confirmation_but_not_dead_source_admission() {
        for change in ["mp", "dead", "disabled", "removed"] {
            let (data, mut commands) = spell_commands();
            let mut ui = BattleUi::default();
            ui.enable_player_spells(data.clone());
            assert!(ui.select_source(&commands, 0));
            assert!(ui.open_spells(&commands));
            assert!(ui.begin_spell(&commands, 331));
            assert!(ui.choose_target(&commands, 5));
            let source = commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap();
            source.vitals.current.mp = 0;
            match change {
                "dead" => source.vitals.current.hp = 0,
                "disabled" => source.vitals.enabled = false,
                "removed" => source.vitals.removed = true,
                _ => {}
            }
            let mask = std::array::from_fn(|slot| [5, 8].contains(&slot));
            assert!(
                BattleUi::validate_spell_selection(
                    &commands,
                    0,
                    331,
                    SpellTargets::Group(mask),
                    &data,
                )
                .is_err(),
            );
            let result = ui.apply_pending(&mut commands);
            if change == "mp" {
                let id = result.unwrap().unwrap();
                commands.advance_to(0.).unwrap();
                assert!(commands.is_spell_preparing(id));
                assert_eq!(commands.command_targets(id).unwrap(), mask);
            } else {
                assert_eq!(result, Err(CommandError::NotReady));
                assert_eq!(
                    commands
                        .validate_player_spell_packet(0, 331, SpellTargets::Group(mask), &data,),
                    Err(CommandError::Spell(SpellError::InvalidActor)),
                );
            }
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 0);
            assert_eq!(commands.battle().rng().draws(), 0);
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(0, 331)
                    .unwrap()
                    .uses,
                0,
            );
        }
    }

    #[test]
    fn deferred_group_packets_keep_the_confirmed_mask_without_weakening_fresh_selection() {
        for change in ["member-dead", "revived", "all-dead", "missing-owner"] {
            let (data, mut commands) = spell_commands();
            if change == "revived" {
                commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(8)
                    .unwrap()
                    .vitals
                    .enabled = false;
            }
            let mut ui = BattleUi::default();
            ui.enable_player_spells(data.clone());
            assert!(ui.select_source(&commands, 0));
            assert!(ui.open_spells(&commands));
            assert!(ui.begin_spell(&commands, 331));
            assert!(ui.choose_target(&commands, 5));
            let mask = std::array::from_fn(|slot| slot == 5 || (slot == 8 && change != "revived"));
            let mut actors = std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
            match change {
                "member-dead" => actors[8].as_mut().unwrap().vitals.enabled = false,
                "revived" => actors[8].as_mut().unwrap().vitals.enabled = true,
                "all-dead" => {
                    for slot in [5, 8] {
                        actors[slot].as_mut().unwrap().vitals.enabled = false;
                    }
                }
                _ => actors[8] = None,
            }
            let mut changed = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 0)
                    .with_party_magic(commands.battle().party_magic().unwrap().clone()),
            );
            assert!(
                BattleUi::validate_spell_selection(
                    &changed,
                    0,
                    331,
                    SpellTargets::Group(mask),
                    &data,
                )
                .is_err(),
                "fresh selection must use the current full mask: {change}",
            );
            let result = ui.apply_pending(&mut changed);
            if matches!(change, "all-dead" | "missing-owner") {
                assert!(result.is_err(), "{change}");
            } else {
                let id = result.unwrap().unwrap();
                assert_eq!(changed.command_targets(id).unwrap(), mask, "{change}");
            }
            assert_eq!(changed.battle().rng().draws(), 0);
            assert_eq!(changed.battle().actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(
                changed.battle().party_magic(),
                commands.battle().party_magic(),
            );
        }
    }

    #[test]
    fn target_selection_only_queues_a_command_and_cannot_submit_twice() {
        let mut commands = commands(false);
        let mut ui = BattleUi::default();
        assert!(!ui.select_source(&commands, 5));
        assert!(ui.select_source(&commands, 0));
        assert!(ui.is_open());
        assert!(ui.begin_attack(&commands));
        assert_eq!(ui.target, Some(5));
        assert!(ui.pending.is_none());
        assert!(!ui.choose_target(&commands, 0));
        assert!(ui.choose_target(&commands, 5));
        assert!(!ui.choose_target(&commands, 5));
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        assert!(ui.apply_pending(&mut commands).unwrap().is_some());
        assert!(!ui.is_open());
        assert_eq!(ui.apply_pending(&mut commands).unwrap(), None);
        commands.advance_to(0.).unwrap();
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn attack_uses_full_command_admission_and_rejects_stale_ready_clicks() {
        let mut unsupported = commands(true);
        let mut ui = BattleUi::default();
        assert!(ui.select_source(&unsupported, 0));
        assert!(BattleUi::attack_targets(&unsupported, 0).is_empty());
        assert!(!ui.begin_attack(&unsupported));
        assert!(ui.choose_defend());
        assert!(ui.apply_pending(&mut unsupported).unwrap().is_some());
        assert!(!unsupported.battle().actor(0).unwrap().vitals.defending);

        let mut commands = commands(false);
        assert!(ui.select_source(&commands, 0));
        assert!(ui.begin_attack(&commands));
        assert!(ui.choose_target(&commands, 5));
        commands.queue_defend(0).unwrap();
        assert_eq!(ui.apply_pending(&mut commands), Err(CommandError::NotReady));
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        assert!(!ui.is_open());
    }

    #[test]
    fn cancelling_discards_pending_click_without_consuming_the_turn() {
        let mut commands = commands(false);
        let mut ui = BattleUi::default();
        assert!(ui.select_source(&commands, 0));
        assert!(ui.choose_defend());
        ui.cancel();
        assert_eq!(ui.apply_pending(&mut commands).unwrap(), None);
        assert!(commands.ready_actors().any(|slot| slot == 0));
    }

    #[test]
    fn target_back_discards_pending_attack_but_keeps_source_ready() {
        let mut commands = commands(false);
        let mut ui = BattleUi::default();
        assert!(ui.select_source(&commands, 0));
        assert!(ui.begin_attack(&commands));
        assert!(ui.choose_target(&commands, 5));
        ui.back();
        assert_eq!(ui.selected_source(), Some(0));
        assert_eq!(ui.target, None);
        assert!(!ui.selecting_target);
        assert_eq!(ui.apply_pending(&mut commands).unwrap(), None);
        assert!(commands.ready_actors().any(|slot| slot == 0));
        assert!(ui.begin_attack(&commands));
        assert_eq!(ui.target, Some(5));
    }

    #[test]
    fn deferred_attack_rejects_new_invulnerability_without_changing_core_admission() {
        let original = commands(false);
        let mut ui = BattleUi::default();
        assert!(ui.select_source(&original, 0));
        assert!(ui.begin_attack(&original));
        assert!(ui.choose_target(&original, 5));
        let actors = std::array::from_fn(|slot| {
            original.battle().actor(slot).cloned().map(|mut actor| {
                if slot == 5 {
                    actor.vitals.invulnerable = true;
                }
                actor
            })
        });
        let mut changed = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        assert!(
            changed
                .validate_attack_command(0, 5, Some(AttackMarkers::NATIVE))
                .is_ok()
        );
        assert_eq!(
            ui.apply_pending(&mut changed),
            Err(CommandError::Attack(AttackError::InvalidTarget))
        );
        assert!(changed.ready_actors().any(|slot| slot == 0));
        assert!(!ui.is_open());
        assert!(ui.select_source(&changed, 0));
        assert!(!ui.begin_attack(&changed));
        assert!(
            changed
                .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
                .is_ok()
        );
    }

    #[test]
    fn drawing_clears_a_pending_click_when_its_actor_has_become_busy() {
        for idle in [true, false] {
            let mut commands = commands(false);
            let mut panel = BattleUi::default();
            assert!(panel.select_source(&commands, 0));
            assert!(panel.choose_defend());
            if idle {
                commands
                    .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
                    .unwrap();
            }
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [idle; ACTOR_SLOTS],
                true,
                None,
            );
            assert!(!panel.is_open());
            assert_eq!(panel.apply_pending(&mut commands).unwrap(), None);
            assert_eq!(commands.ready_actors().any(|slot| slot == 0), !idle);
            context.render();
        }
    }

    #[test]
    fn scene_hits_keep_last_eligible_target_and_clicking_empty_space_confirms_it() {
        let original = commands(false);
        let mut actors = std::array::from_fn(|slot| original.battle().actor(slot).cloned());
        actors[8] = actors[5].clone();
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        let mut panel = BattleUi::default();
        assert!(panel.select_source(&commands, 0));
        assert!(panel.begin_attack(&commands));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.io_mut().add_mouse_pos_event([700., 100.]);
        context.fonts().build_rgba32_texture();
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for hits in [
            std::array::from_fn(|slot| [5, 8].contains(&slot)),
            [false; ACTOR_SLOTS],
        ] {
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                true,
                Some(hits),
            );
            context.render();
            assert_eq!(panel.target, Some(8));
            assert!(panel.pending.is_none());
            assert!(commands.ready_actors().any(|slot| slot == 0));
        }
        for down in [true, false] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                true,
                Some([false; ACTOR_SLOTS]),
            );
            context.render();
            assert_eq!(panel.pending.is_some(), !down);
        }
        let id = panel.apply_pending(&mut commands).unwrap().unwrap();
        commands.advance_to(0.).unwrap();
        assert_eq!(commands.melee_presentation_slots(id).unwrap(), (0, 8));
        assert_eq!(commands.battle().actor(8).unwrap().vitals.current.hp, 10000);
        assert!(!panel.is_open());
    }

    #[test]
    fn unavailable_source_discards_owned_target_completion_before_reselection() {
        let commands = commands(false);
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();
        for completion in [
            NativeTargetFrame::SpellQueued,
            NativeTargetFrame::Opening,
            NativeTargetFrame::Completed(Some(BattleUiCommand::Attack {
                source: 0,
                target: 5,
            })),
            NativeTargetFrame::Completed(None),
            NativeTargetFrame::Returning,
        ] {
            let mut panel = BattleUi::default();
            assert!(panel.select_source(&commands, 0));
            assert!(panel.begin_attack(&commands));
            panel.target_frame = completion;
            panel.cancel_unavailable_source(&commands, [false; ACTOR_SLOTS]);
            assert!(!panel.is_open());
            assert!(panel.select_source(&commands, 0));
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.pending.is_none());
            assert!(!panel.selecting_target);
            assert!(panel.take_pending().is_none());
        }
    }

    #[test]
    fn scene_target_cancel_delays_the_edge_and_overrides_simultaneous_confirmation() {
        let commands = commands(false);
        let mut panel = BattleUi::default();
        assert!(panel.select_source(&commands, 0));
        assert!(panel.begin_attack(&commands));
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.io_mut().add_mouse_pos_event([400., 200.]);
        context.fonts().build_rgba32_texture();
        for (left, right, selecting) in [
            (false, false, true),
            (true, true, true),
            (false, false, false),
        ] {
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, left);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Right, right);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                true,
                Some(std::array::from_fn(|slot| slot == 5)),
            );
            context.render();
            assert_eq!(panel.selecting_target, selecting);
            assert!(panel.pending.is_none());
            assert_eq!(panel.selected_source(), Some(0));
            assert!(commands.ready_actors().any(|slot| slot == 0));
        }
    }

    #[test]
    fn fallback_target_cancel_does_not_require_scene_hit_data() {
        for right in [false, true] {
            let commands = commands(false);
            let mut panel = BattleUi::default();
            assert!(panel.select_source(&commands, 0));
            assert!(panel.begin_attack(&commands));
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            for (down, selecting) in [(false, true), (true, true), (false, false)] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Right, right && down);
                context
                    .io_mut()
                    .add_key_event(imgui::Key::Escape, !right && down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selecting_target, selecting);
                assert_eq!(panel.selected_source(), Some(0));
                assert!(panel.pending.is_none());
            }
        }
    }

    fn check_physical_target_input(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        for spell in [false, true] {
            for case in native["cases"].as_array().unwrap() {
                let (data, commands) = spell_commands();
                let mut panel = BattleUi::default();
                let models =
                    std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
                panel.set_skin(skin.clone(), &commands, &models).unwrap();
                panel.enable_player_spells(data);
                assert!(panel.select_source(&commands, 0));
                let names = std::array::from_fn(|slot| format!("actor-{slot}"));
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().config_input_trickle_event_queue = false;
                context.io_mut().add_mouse_pos_event([size[0] / 2., 100.]);
                context.fonts().build_rgba32_texture();
                for _ in 0..2 {
                    panel.draw(context.frame(), &commands, &names);
                    context.render();
                }
                if spell {
                    assert!(panel.open_spells(&commands));
                    assert!(panel.begin_spell(&commands, 301));
                } else {
                    assert!(panel.begin_attack(&commands));
                }
                panel.take_audio();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                let marker = [[460., 8.], [524., 8.], [524., 72.], [460., 72.]]
                    .map(|pos| [canvas[0] + pos[0] * scale, canvas[1] + pos[1] * scale]);
                for step in case["steps"].as_array().unwrap() {
                    if step["reopen"] == true {
                        panel.cancel();
                        assert!(panel.select_source(&commands, 0));
                        if spell {
                            assert!(panel.open_spells(&commands));
                            assert!(panel.begin_spell(&commands, 301));
                        } else {
                            assert!(panel.begin_attack(&commands));
                        }
                    }
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, step["down"] == true);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Right, step["right"] == true);
                    context
                        .io_mut()
                        .add_key_event(imgui::Key::Escape, step["escape"] == true);
                    let hits = std::array::from_fn(|slot| {
                        step["hits"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|hit| hit == slot as u64)
                    });
                    let wheel_return = !spell
                        && step["cancelled"] == true
                        && step["ran"] != true
                        && panel.command_source.is_none();
                    panel.draw_with_actor_idle(
                        context.frame(),
                        &commands,
                        &names,
                        [true; ACTOR_SLOTS],
                        true,
                        (step["enabled"] == true && step["ran"] == true).then_some(hits),
                    );
                    let draw = context.render();
                    let pending = step["finished"] == true && step["cancelled"] != true;
                    assert_eq!(
                        panel.pending.is_some(),
                        pending,
                        "{size:?} spell{spell}: {case}: {step}"
                    );
                    assert_eq!(
                        panel.selecting_target,
                        step["cancelled"] != true,
                        "{case}: {step}"
                    );
                    if pending {
                        let target = step["result"].as_u64().unwrap() as usize;
                        assert_eq!(
                            panel.pending,
                            Some(if spell {
                                BattleUiCommand::Spell {
                                    source: 0,
                                    spell: 301,
                                    targets: SpellTargets::Single(target),
                                }
                            } else {
                                BattleUiCommand::Attack { source: 0, target }
                            }),
                            "{case}: {step}"
                        );
                    }
                    let selected = panel.selected_scene_actors(&commands);
                    assert_eq!(
                        &selected[5..],
                        &step["labels"].as_array().unwrap()[5..]
                            .iter()
                            .map(|v| v == 1)
                            .collect::<Vec<_>>(),
                        "{case}: {step}"
                    );
                    assert_eq!(
                        draw.draw_lists()
                            .map(|list| list
                                .vtx_buffer()
                                .windows(4)
                                .filter(|vertices| vertices.iter().map(|v| v.pos).eq(marker)
                                    && vertices.iter().all(|v| v.col == [255, 126, 126, 255]))
                                .count())
                            .sum::<usize>(),
                        step["labels"].as_array().unwrap()[5..]
                            .iter()
                            .filter(|v| *v == 1)
                            .count(),
                        "target artwork at {size:?}: {case}: {step}"
                    );
                    assert_eq!(
                        panel.take_audio(),
                        if wheel_return
                            || (spell && step["ran"] == true && step["cancelled"] == true)
                        {
                            vec![super::super::audio_playback::AudioCue {
                                name: "wa003".into(),
                            }]
                        } else {
                            vec![]
                        },
                        "{case}: {step}"
                    );
                    assert_eq!(panel.selecting_spell, spell && step["cancelled"] == true);
                    assert!(commands.ready_actors().any(|slot| slot == 0));
                    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
                    assert_eq!(
                        commands
                            .battle()
                            .party_magic()
                            .unwrap()
                            .progress(0, 301)
                            .unwrap()
                            .uses,
                        0
                    );
                }
            }
        }
    }

    fn check_physical_spell_mouse(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        for case in native["cases"].as_array().unwrap() {
            if case["name"].as_str().unwrap().starts_with("press-") {
                continue;
            }
            let (data, commands) = scrolling_spell_commands();
            let mut panel = BattleUi::default();
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let root = [
                ((size[0] - 800. * scale) / 2. + 2. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 278. * scale).floor(),
            ];
            context.io_mut().add_mouse_pos_event([size[0] - 10., 20.]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            panel.spell_hover[3] = Some(0);
            for step in case["steps"].as_array().unwrap() {
                context.io_mut().delta_time = step["milliseconds"].as_f64().unwrap() as f32 / 1000.;
                context.io_mut().add_mouse_pos_event([
                    root[0] + (39.5 + step["mouse"][0].as_f64().unwrap() as f32) * scale,
                    root[1] + (78.5 + step["mouse"][1].as_f64().unwrap() as f32) * scale,
                ]);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, step["down"] == true);
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                let activated = step["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e[0] == 1007);
                assert_eq!(panel.selecting_target, activated, "{case}: {step} {size:?}");
                assert_eq!(
                    panel.spell_scroll[3].first,
                    step["painted_scrollbar"]["value"].as_u64().unwrap() as usize
                );
                assert_eq!(
                    panel.spell_first[3],
                    step["first"].as_u64().unwrap() as usize
                );
                assert_eq!(
                    panel.spell_hover[3],
                    usize::try_from(step["hovered"].as_i64().unwrap()).ok()
                );
                if !activated {
                    for packet in step["images"].as_array().unwrap() {
                        let rect: [f32; 4] =
                            std::array::from_fn(|i| packet["rect"][i].as_f64().unwrap() as f32);
                        let left = root[0] + (39. + rect[0]) * scale;
                        let top = root[1] + (78. + rect[1]) * scale;
                        let right = root[0] + (39. + rect[2]) * scale;
                        let bottom = root[1] + (78. + rect[3]) * scale;
                        let expected = [[left, top], [right, top], [right, bottom], [left, bottom]];
                        assert!(
                            draw.draw_lists()
                                .any(|list| list.vtx_buffer().windows(4).any(|quad| {
                                    quad.iter().zip(expected).all(|(vertex, pos)| {
                                        vertex.pos == pos && vertex.col == [255; 4]
                                    })
                                })),
                            "native scroll draw {packet} at {size:?}"
                        );
                    }
                }
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    if activated { vec!["wa002"] } else { vec![] }
                );
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
                assert!(panel.pending.is_none());
                if activated {
                    panel.back();
                    assert_eq!(
                        panel.take_audio(),
                        [super::super::audio_playback::AudioCue {
                            name: "wa003".into(),
                        }]
                    );
                }
            }
        }
    }

    #[test]
    fn spell_target_cancel_is_not_replayed_to_the_reopened_menu() {
        for right in [false, true] {
            let (data, commands) = spell_commands();
            let mut panel = BattleUi::default();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            assert!(panel.begin_spell(&commands, 301));
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([110., 373.]);
            for (index, down) in [false, true, true, true, false, false]
                .into_iter()
                .enumerate()
            {
                context
                    .io_mut()
                    .add_key_event(imgui::Key::Escape, down && !right);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Right, down && right);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                context.io_mut().add_key_event(imgui::Key::Enter, down);
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    Some([false; ACTOR_SLOTS]),
                );
                context.render();
                assert_eq!(panel.selecting_target, index < 2, "{index} right{right}");
                assert_eq!(panel.selecting_spell, index >= 2, "{index} right{right}");
                assert_eq!(panel.selected_source(), Some(0));
                assert!(panel.pending.is_none());
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            }
        }
    }

    fn check_original_spell_entry(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;
        let (data, original) = spell_commands();
        let models = std::array::from_fn(|_| "101".to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &data));
            let commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot == source {
                            original.battle().actor(0).cloned()
                        } else if slot >= 5 {
                            original.battle().actor(slot).cloned()
                        } else {
                            None
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            panel.spell_tabs[source] = case["group"].as_u64().unwrap() as usize;
            assert!(panel.select_source(&commands, source));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            context.io_mut().add_mouse_pos_event([
                (size[0] - 800. * scale) / 2. + 35. * scale,
                (size[1] - 600. * scale) / 2. + 401. * scale,
            ]);
            for down in [false, true, false, false, false] {
                context.io_mut().delta_time = 0.016;
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            let mut expected = vec!["wa003", "wa001"];
            expected.extend(
                case["frames"][0]["audio"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cue| cue["name"].as_str().unwrap()),
            );
            assert_eq!(
                panel
                    .take_audio()
                    .iter()
                    .map(|cue| cue.name.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{case} {size:?}"
            );
            for frame in case["frames"].as_array().unwrap().iter().skip(1) {
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    frame["audio"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|cue| cue["name"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    "{case} {size:?}"
                );
            }
            assert!(panel.selecting_spell);
            assert_eq!(panel.selected_source(), Some(source));
            assert_eq!(
                panel.spell_tabs[source],
                case["group"].as_u64().unwrap() as usize
            );
            assert!(!panel.selecting_target);
            assert!(panel.pending.is_none());
            assert_eq!(
                commands.battle().actor(source).unwrap().vitals.current.mp,
                100
            );
            assert!(commands.ready_actors().any(|slot| slot == source));
            assert!(panel.begin_spell(&commands, 301));
            let returned = native["returns"]
                .as_array()
                .unwrap()
                .iter()
                .find(|returned| {
                    returned["source"] == case["source"] && returned["group"] == case["group"]
                })
                .unwrap();
            for (index, down) in [false, true, true, true, true, false, false]
                .into_iter()
                .enumerate()
            {
                context.io_mut().add_key_event(imgui::Key::Escape, down);
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    Some([false; ACTOR_SLOTS]),
                );
                context.render();
                assert_eq!(
                    panel.selecting_target,
                    index < 2,
                    "{case} frame{index} {size:?}"
                );
                assert_eq!(
                    panel.selecting_spell,
                    index >= 2,
                    "{case} frame{index} {size:?}"
                );
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    if index == 2 {
                        returned["audio"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|cue| cue["name"].as_str().unwrap())
                            .collect::<Vec<_>>()
                    } else {
                        vec![]
                    },
                    "{case} frame{index} {size:?}"
                );
                assert!(panel.pending.is_none());
                assert_eq!(panel.selected_source(), Some(source));
                assert_eq!(
                    commands.battle().actor(source).unwrap().vitals.current.mp,
                    100
                );
            }
        }
    }

    fn check_original_selector_dispatch(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;
        let (data, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell"] == true;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &data));
            let mut commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot == source {
                            original.battle().actor(0).cloned()
                        } else if slot >= 5 {
                            original.battle().actor(slot).cloned()
                        } else {
                            None
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            assert!(panel.select_source(&commands, source));
            assert!(commands.set_selection_source(Some(source)));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([size[0] - 1., 100.]);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            panel.take_audio();
            if spell {
                assert!(panel.open_spells(&commands));
                assert!(panel.begin_spell(&commands, 301));
            } else {
                assert!(panel.begin_attack(&commands));
            }
            for (index, down) in [false, true, true, true].into_iter().enumerate() {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Right, down);
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    false,
                    Some([false; ACTOR_SLOTS]),
                );
                context.render();
                let expected = if index < 2 {
                    vec![]
                } else {
                    case[if index == 2 { "returned" } else { "next" }]["audio"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|cue| cue["name"].as_str().unwrap().to_owned())
                        .collect()
                };
                assert_eq!(
                    panel
                        .take_audio()
                        .into_iter()
                        .map(|cue| cue.name)
                        .collect::<Vec<_>>(),
                    expected,
                    "{case} {size:?} frame{index}",
                );
                assert_eq!(panel.selecting_target, index < 2);
                assert_eq!(panel.selected_source(), Some(source));
                if index >= 2 {
                    assert_eq!(panel.selecting_spell, spell);
                }
                assert!(panel.pending.is_none());
                assert!(commands.battle().timeline().meter(source).unwrap().held());
                assert!(commands.ready_actors().any(|slot| slot == source));
                assert_eq!(
                    commands.battle().actor(source).unwrap().vitals.current.mp,
                    100
                );
            }
        }
    }

    fn check_original_defend_paint(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        let (_, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let origin = [canvas[0] + 10. * scale, canvas[1] + 225. * scale].map(f32::floor);
        for case in native["cases"].as_array().unwrap().iter().filter(|case| {
            // Modal permission is replayed separately; its live owner is not bound yet.
            case["name"] == "normal"
        }) {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut commands = BattleCommands::new(BattleState::new(
                std::array::from_fn(|slot| {
                    if slot == source {
                        original.battle().actor(0).cloned()
                    } else if slot >= 5 {
                        original.battle().actor(slot).cloned()
                    } else {
                        None
                    }
                }),
                Opening::PartyReady,
                6,
                0,
            ));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            assert!(panel.select_source(&commands, source));
            assert!(commands.set_selection_source(Some(source)));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().delta_time = 0.016;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                let point = frame["mouse"].as_array().unwrap();
                context.io_mut().add_mouse_pos_event([
                    origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                    origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                ]);
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Left,
                    frame["down"].as_bool().unwrap(),
                );
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                let visible = draw.draw_lists().any(|list| {
                    list.vtx_buffer().iter().any(|vertex| {
                        (vertex.pos[0] - origin[0]).abs() < 0.1
                            && (vertex.pos[1] - origin[1]).abs() < 0.1
                    })
                });
                assert_eq!(
                    visible,
                    frame["visible"] == 1,
                    "{case} {size:?} frame{index}"
                );
                assert_eq!(
                    panel.pending == Some(BattleUiCommand::Defend { source }),
                    frame["pending"].as_bool().unwrap(),
                    "{case} {size:?} frame{index}"
                );
                assert_eq!(
                    panel.selected_scene_labels(&commands)[source],
                    frame["label"].as_bool().unwrap()
                );
                assert_eq!(
                    commands.battle().timeline().meter(source).unwrap().held(),
                    frame["held"].as_bool().unwrap()
                );
                let mut expected = Vec::new();
                if index == 0 {
                    expected.push("wa003");
                }
                expected.extend(
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["kind"] == "sound")
                        .map(|event| event["name"].as_str().unwrap()),
                );
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    expected,
                );
                assert!(!commands.battle().actor(source).unwrap().vitals.defending);
            }
        }
    }

    fn check_original_target_frame_paint(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        let original = commands(false);
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let origin = [canvas[0] + 10. * scale, canvas[1] + 225. * scale].map(f32::floor);
        let manager = native["manager"] == true;
        let entry_manager = native["entry_manager"] == true;
        let casting = native["cast"] == true;
        let guard = native["guard"] == true;
        let attack = native["attack"] == true;
        let defend = native["defend"] == true;
        // A supplied dummy callback has no live command owner.
        for case in native["cases"].as_array().unwrap().iter().filter(|case| {
            (!casting || guard || case["earlier"] != true)
                && (!attack || case["complete"] != true)
                && case["owned_replay"] != false
        }) {
            let source = case["source"].as_u64().unwrap() as usize;
            let preparation = case["rank"].is_u64();
            let owned_action = preparation || attack || defend;
            let spell_data = case["rows"].as_array().map(|rows| {
                let template = spell_commands().0;
                let definitions: Vec<_> = rows
                    .iter()
                    .map(|row| {
                        let mut definition = template.magic(301).unwrap().clone();
                        definition.id = row["id"].as_u64().unwrap() as u32;
                        definition.target_mode = row["mode"].as_u64().unwrap() as u8;
                        definition.mp_cost = row["mp_cost"].as_i64().unwrap() as i32;
                        definition.elements = [false; 5];
                        definition.elements[if case["group"] == 3 { 2 } else { 4 }] = true;
                        definition
                    })
                    .collect();
                Rc::new(crate::openpal3::loaders::stats::test_data_with_magic(
                    &definitions,
                ))
            });
            let mut state = BattleState::new(
                std::array::from_fn(|slot| {
                    if slot == source || case["other"] == slot {
                        let mut actor = original.battle().actor(0).unwrap().clone();
                        actor.vitals.current.mp = 100;
                        actor.vitals.maximum.mp = 100;
                        if native["fatal_selector"] == true {
                            actor.vitals.current.hp = 100;
                            actor.vitals.maximum.hp = 100;
                        }
                        if owned_action {
                            actor.attributes.speed = 20;
                        }
                        Some(actor)
                    } else if case["enemies"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|enemy| enemy == slot)
                    {
                        let mut actor = original.battle().actor(5).unwrap().clone();
                        actor.vitals.maximum.hp = 100;
                        actor.vitals.current.hp = if slot == 5 { 50 } else { 100 };
                        Some(actor)
                    } else {
                        None
                    }
                }),
                Opening::PartyReady,
                6,
                0,
            );
            if let Some(data) = &spell_data {
                let mut magic = crate::openpal3::states::magic::MagicState::default();
                for definition in data.magics() {
                    assert!(magic.learn(source as i32, definition.id, data));
                }
                if preparation {
                    let mut value = serde_json::to_value(&magic).unwrap();
                    value["learned"][source]["301"]["level"] = case["rank"].clone();
                    magic = serde_json::from_value(value).unwrap();
                }
                state = state.with_party_magic(magic);
            }
            if case["other_ready"] == false && !guard {
                assert!(state.timeline_mut().set_progress(
                    case["other"].as_u64().unwrap() as usize,
                    0,
                    0,
                    false,
                ));
            }
            let mut commands = BattleCommands::new(state);
            if owned_action {
                commands.set_running(true);
            }
            if guard {
                commands
                    .queue_defend(case["other"].as_u64().unwrap() as usize)
                    .unwrap();
            }
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            if let Some(data) = spell_data {
                panel.enable_player_spells(data);
                panel.spell_tabs[source] = case["group"].as_u64().unwrap() as usize;
            }
            assert!(panel.select_source(&commands, source));
            assert!(commands.set_selection_source(Some(source)));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().delta_time = 0.016;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let mut idle = [true; ACTOR_SLOTS];
            let mut turns = [0; ACTOR_SLOTS];
            for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                if let Some(change) = frame["hp_change"].as_object() {
                    commands.battle_mut_for_test().mutate_hp_for_test(
                        change["slot"].as_u64().unwrap() as usize,
                        change["delta"].as_i64().unwrap() as i32,
                    );
                    for (slot, died) in commands.take_deaths().into_iter().enumerate() {
                        if died {
                            panel.notify_death(slot);
                        }
                    }
                    commands.normalize_resources();
                }
                if let Some(changes) = frame["role_changes"].as_object() {
                    assert_eq!(changes["present"], true);
                    for slot in changes["slots"].as_array().unwrap() {
                        let actor = commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(slot.as_u64().unwrap() as usize)
                            .unwrap();
                        actor.vitals.enabled = changes["alive"] == true;
                        actor.vitals.current.hp = if actor.vitals.enabled {
                            actor.vitals.maximum.hp
                        } else {
                            0
                        };
                    }
                }
                let enemy_hp = commands.battle().actor(5).unwrap().vitals.current.hp;
                let expected = &frame["after_selector"];
                if native["fatal_selector"] == true {
                    for (slot, key) in [
                        (source, "source_hp"),
                        (case["other"].as_u64().unwrap() as usize, "other_hp"),
                    ] {
                        assert_eq!(
                            commands.battle().actor(slot).unwrap().vitals.current.hp,
                            expected[key].as_i64().unwrap() as i32,
                            "HP source{source} slot{slot} frame{index}"
                        );
                    }
                }
                if manager {
                    if entry_manager && owned_action {
                        commands
                            .advance_before_player_manager(
                                frame["now"].as_f64().unwrap() as f32 / 1000.,
                            )
                            .unwrap();
                    }
                    panel.begin_command_frame();
                    panel.select_ready_source(&commands, idle);
                    if let Some(command) = panel.take_pending() {
                        let admission = frame["admissions"]
                            .as_array()
                            .unwrap()
                            .first()
                            .or_else(|| {
                                case["steps"].as_array().unwrap().iter().find_map(|frame| {
                                    frame["admissions"].as_array().unwrap().first()
                                })
                            })
                            .unwrap();
                        let packet = &admission["packet"];
                        assert_eq!(
                            command,
                            if defend {
                                BattleUiCommand::Defend {
                                    source: packet[2].as_u64().unwrap() as usize,
                                }
                            } else if let Some(spell) = case["spell"].as_u64() {
                                BattleUiCommand::Spell {
                                    source,
                                    spell: spell as u32,
                                    targets: SpellTargets::Single(
                                        packet[3].as_u64().unwrap() as usize
                                    ),
                                }
                            } else {
                                BattleUiCommand::Attack {
                                    source,
                                    target: packet[3].as_u64().unwrap() as usize,
                                }
                            }
                        );
                        if let BattleUiCommand::Defend { source } = command {
                            commands.queue_defend(source).unwrap();
                        } else if preparation {
                            let BattleUiCommand::Spell {
                                source,
                                spell,
                                targets,
                            } = command
                            else {
                                unreachable!()
                            };
                            commands
                                .queue_player_spell(
                                    source,
                                    spell,
                                    targets,
                                    panel.spell_data.as_ref().unwrap(),
                                )
                                .unwrap();
                        } else if attack {
                            let BattleUiCommand::Attack { source, target } = command else {
                                unreachable!()
                            };
                            commands.queue_attack(source, target).unwrap();
                        } else {
                            // The older probe supplies busy/readiness at its action-body leaf.
                            idle[source] = false;
                            assert!(
                                commands
                                    .battle_mut_for_test()
                                    .timeline_mut()
                                    .set_progress(source, 0, 0, false)
                            );
                            assert!(commands.set_selection_source(None));
                        }
                    }
                    if owned_action {
                        if frame["supplied_guard_counter"] == true {
                            turns[case["other"].as_u64().unwrap() as usize] += 1;
                        }
                        assert!(commands.set_selection_source(panel.native_selected_source()));
                        commands.set_paused(panel.is_open());
                        let events = if entry_manager {
                            commands.advance_after_player_manager(
                                frame["now"].as_f64().unwrap() as f32 / 1000.,
                            )
                        } else {
                            commands.advance_to_with_turns(
                                frame["now"].as_f64().unwrap() as f32 / 1000.,
                                turns,
                            )
                        }
                        .unwrap();
                        if casting {
                            for event in events {
                                if let super::super::commands::CommandEvent::SpellReady {
                                    id, ..
                                } = event
                                {
                                    commands
                                        .start_spell_presentation(
                                            id,
                                            super::super::casting::SpellTiming {
                                                first_visual: 0.,
                                                second_visual: 0.,
                                                effect: 1.,
                                            },
                                        )
                                        .unwrap();
                                }
                            }
                        }
                        let meter = commands.battle().timeline().meter(source).unwrap();
                        let native = &frame["after_timeline"];
                        // The fatal fixture controls badge disable and dead-model clocks.
                        // Its dead-source meter before selector cleanup is not bound.
                        if !defend || native["source_hp"] != 0 {
                            assert_eq!(
                                (
                                    meter.ready,
                                    meter.action,
                                    meter.action_rate,
                                    meter.preparing,
                                    meter.held()
                                ),
                                (
                                    native["ready"].as_i64().unwrap() as i32,
                                    native["action"].as_i64().unwrap() as i32,
                                    native["rate"].as_u64().unwrap() as u8,
                                    native["preparing"] == true,
                                    native["held"] == true,
                                ),
                                "preparation source{source} rank{} frame{index} {size:?}",
                                case["rank"],
                            );
                        }
                        assert_eq!(
                            commands.battle().timeline().paused(),
                            native["paused"] == true
                        );
                    }
                }
                let point = frame["mouse"].as_array().unwrap();
                context.io_mut().add_mouse_pos_event([
                    origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                    origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                ]);
                for (button, key) in [
                    (imgui::MouseButton::Left, "down"),
                    (imgui::MouseButton::Right, "right"),
                ] {
                    context
                        .io_mut()
                        .add_mouse_button_event(button, frame[key] == true);
                }
                context
                    .io_mut()
                    .add_key_event(imgui::Key::Escape, frame["escape"] == true);
                let hits = std::array::from_fn(|slot| {
                    frame["hits"]
                        .as_array()
                        .is_some_and(|hits| hits.iter().any(|hit| hit == slot))
                });
                if native["fatal_selector"] == true {
                    assert!(commands.set_selection_source(panel.native_selected_source()));
                    commands.set_paused(panel.is_open());
                }
                let source_cancelled = panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    idle,
                    true,
                    Some(hits),
                );
                if native["fatal_selector"] == true {
                    if source_cancelled {
                        commands.set_paused(false);
                    }
                    assert_eq!(
                        commands.battle().timeline().paused(),
                        expected["paused"] == true,
                        "pause source{source} {} {} frame{index}",
                        case["kind"],
                        case["boundary"],
                    );
                    if idle[source] {
                        assert_eq!(
                            commands.battle().timeline().meter(source).unwrap().held(),
                            expected["held"] == true,
                            "hold source{source} {} {} frame{index}",
                            case["kind"],
                            case["boundary"],
                        );
                    }
                }
                let draw = context.render();
                let labels: [bool; ACTOR_SLOTS] =
                    std::array::from_fn(|slot| expected["labels"][slot] == 1);
                assert_eq!(
                    panel.selected_scene_labels(&commands),
                    labels,
                    "labels source{source} enemies{} {} {size:?} frame{index}",
                    case["enemies"],
                    case["kind"],
                );
                let selected = if panel.selecting_target {
                    panel.selected_scene_actors(&commands)
                } else {
                    [false; ACTOR_SLOTS]
                };
                assert_eq!(
                    selected,
                    std::array::from_fn(|slot| expected["models"][slot] == 1),
                    "model flags source{source} {} {size:?} frame{index}",
                    case["kind"],
                );
                assert_eq!(
                    panel.pending.is_some(),
                    expected["pending"] == true,
                    "pending source{source} {} {size:?} frame{index}",
                    case["kind"],
                );
                let mut owners = std::array::from_fn(|slot| {
                    expected["models"][slot] == 1
                        || if manager {
                            expected["source"] == slot
                        } else {
                            slot == source && expected["held"] == true
                        }
                });
                if native["transition_death"] == true
                    && expected["callback_state"] == 4
                    && expected["selector_cancelled"] != true
                    && frame["down"] == true
                    && frame["right"] != true
                    && frame["escape"] != true
                {
                    // A future death can prevent publication of an already accepted target.
                    owners[expected["selected"].as_u64().unwrap() as usize] = true;
                }
                let published = [
                    Some(expected),
                    case["steps"]
                        .get(index + 1)
                        .map(|next| &next["after_selector"]),
                ]
                .into_iter()
                .flatten()
                .find(|next| next["pending"] == true);
                if let Some(published) = published {
                    if defend {
                        owners[published["packet"][2].as_u64().unwrap() as usize] = true;
                    } else if case["mode"] == 4 {
                        for (slot, owner) in owners.iter_mut().enumerate() {
                            *owner |= published["packet_bytes"].as_array().map_or_else(
                                || {
                                    case["enemies"]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .any(|enemy| enemy == slot)
                                },
                                |bytes| bytes[0x1d + slot].as_u64().unwrap() != 0,
                            );
                        }
                    } else {
                        owners[published["selected"].as_u64().unwrap() as usize] = true;
                    }
                }
                assert_eq!(
                    panel.required_actor_owners(&commands),
                    owners,
                    "UI owners source{source} {} {size:?} frame{index}",
                    case["kind"]
                );
                if expected["pending"] != true {
                    assert!(panel.take_pending().is_none());
                } else {
                    let command = if defend {
                        BattleUiCommand::Defend {
                            source: expected["packet"][2].as_u64().unwrap() as usize,
                        }
                    } else if let Some(spell) = case["spell"].as_u64() {
                        BattleUiCommand::Spell {
                            source,
                            spell: spell as u32,
                            targets: spell_selection::targets(
                                commands.battle(),
                                case["mode"].as_u64().unwrap() as u8,
                                expected["selected"].as_u64().unwrap() as usize,
                            )
                            .unwrap(),
                        }
                    } else {
                        BattleUiCommand::Attack {
                            source,
                            target: expected["selected"].as_u64().unwrap() as usize,
                        }
                    };
                    assert_eq!(panel.pending, Some(command));
                    if let (
                        BattleUiCommand::Spell {
                            source,
                            spell,
                            targets: SpellTargets::Group(mask),
                        },
                        Some(bytes),
                    ) = (command, expected["packet_bytes"].as_array())
                    {
                        assert_eq!(expected["packet"][0], 0x105);
                        assert_eq!(expected["packet"][1], spell);
                        assert_eq!(expected["packet"][2], source);
                        assert_eq!(
                            mask,
                            std::array::from_fn(|slot| {
                                bytes[0x1d + slot].as_u64().unwrap() != 0
                            })
                        );
                    }
                }
                let visible = draw.draw_lists().any(|list| {
                    list.vtx_buffer().iter().any(|vertex| {
                        (vertex.pos[0] - origin[0]).abs() < 0.1
                            && (vertex.pos[1] - origin[1]).abs() < 0.1
                    })
                });
                assert_eq!(
                    visible,
                    expected["wheel_visible"] == 1,
                    "wheel source{source} {} {size:?} frame{index}",
                    case["kind"],
                );
                if expected.get("spell_visible").is_some() {
                    let spell_origin =
                        [canvas[0] + 2. * scale, canvas[1] + 278. * scale].map(f32::floor);
                    let visible = draw.draw_lists().any(|list| {
                        list.vtx_buffer().iter().any(|vertex| {
                            (vertex.pos[0] - spell_origin[0]).abs() < 0.1
                                && (vertex.pos[1] - spell_origin[1]).abs() < 0.1
                        })
                    });
                    assert_eq!(
                        visible,
                        expected["spell_visible"] == 1,
                        "spell root source{source} {} {size:?} frame{index}",
                        case["kind"],
                    );
                    if visible {
                        let tab = panel.spell_tabs[source];
                        assert_eq!(tab, expected["tab"].as_u64().unwrap() as usize);
                        assert_eq!(
                            panel.spell_first[tab],
                            expected["first"].as_u64().unwrap() as usize
                        );
                        assert_eq!(
                            panel.spell_hover[tab].map_or(-1, |row| row as i64),
                            expected["hovered"].as_i64().unwrap(),
                            "spell hover source{source} {} {size:?} frame{index}",
                            case["kind"],
                        );
                    }
                    assert_eq!(
                        commands.battle().actor(source).unwrap().vitals.current.mp,
                        100
                    );
                }
                let mut audio = Vec::new();
                if index == 0 {
                    audio.push("wa003");
                }
                audio.extend(
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["kind"] == "sound")
                        .map(|event| event["name"].as_str().unwrap()),
                );
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    audio,
                    "audio source{source} {} {} {size:?} frame{index}",
                    case["kind"],
                    case["boundary"],
                );
                if manager {
                    assert!(commands.set_selection_source(panel.native_selected_source()));
                    let other = case["other"].as_u64().unwrap() as usize;
                    assert_eq!(
                        commands.battle().timeline().meter(other).unwrap().held(),
                        expected["other_held"] == true
                    );
                    assert_eq!(
                        panel.selected_source(),
                        expected["source"].as_u64().map(|source| source as usize),
                        "manager source{} {} frame{index}",
                        source,
                        case["kind"]
                    );
                    assert_eq!(
                        panel.command_buttons.states,
                        std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                        "manager button states source{source} {} {} frame{index}",
                        case["kind"],
                        case["boundary"]
                    );
                } else {
                    assert!(commands.battle().timeline().meter(source).unwrap().held());
                    assert_eq!(panel.selected_source(), Some(source));
                }
                assert_eq!(
                    commands.battle().actor(5).unwrap().vitals.current.hp,
                    enemy_hp
                );
                if let Some(action) = frame["supplied_action"].as_i64() {
                    let meter = commands.battle().timeline().meter(source).unwrap();
                    let (ready, preparing) = (meter.ready, meter.preparing);
                    assert!(commands.battle_mut_for_test().timeline_mut().set_progress(
                        source,
                        ready,
                        action as i32,
                        preparing
                    ));
                }
            }
        }
    }

    fn check_original_wheel_transition_paint(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;

        let (data, original) = scrolling_spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let origin = [canvas[0] + 10. * scale, canvas[1] + 225. * scale].map(f32::floor);
        for case in native["cases"].as_array().unwrap().iter().filter(|case| {
            // Attack's supplied target-group completion is not physical cancel input.
            case["spell"] == true || case["cancel"] == false
        }) {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut magic = MagicState::default();
            for spell in 301..309 {
                assert!(magic.learn(source as i32, spell, &data));
            }
            let mut commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot == source {
                            original.battle().actor(0).cloned()
                        } else if slot >= 5 {
                            original.battle().actor(slot).cloned()
                        } else {
                            None
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            panel.spell_tabs[source] = 3;
            assert!(panel.select_source(&commands, source));
            assert!(commands.set_selection_source(Some(source)));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().delta_time = 0.016;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                let point = frame["mouse"].as_array().unwrap();
                context.io_mut().add_mouse_pos_event([
                    origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                    origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                ]);
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Left,
                    frame["down"].as_bool().unwrap(),
                );
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Right,
                    frame["right"].as_bool().unwrap_or(false),
                );
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    Some([false; ACTOR_SLOTS]),
                );
                let draw = context.render();
                for (root, rect) in [
                    ("wheel", super::super::ui_skin::COMMAND_PANEL),
                    ("spell", spell_selection::PANEL),
                ] {
                    let origin =
                        [canvas[0] + rect[0] * scale, canvas[1] + rect[1] * scale].map(f32::floor);
                    let visible = draw.draw_lists().any(|list| {
                        list.vtx_buffer().iter().any(|vertex| {
                            (vertex.pos[0] - origin[0]).abs() < 0.1
                                && (vertex.pos[1] - origin[1]).abs() < 0.1
                        })
                    });
                    assert_eq!(
                        visible,
                        frame["painted_roots"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|value| value == root),
                        "{root} source{source} spell{} cancel{} {size:?} frame{index}",
                        case["spell"],
                        case["cancel"],
                    );
                }
                let mut expected = Vec::new();
                if index == 0 {
                    expected.push("wa003");
                }
                expected.extend(
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["kind"] == "sound")
                        .map(|event| event["name"].as_str().unwrap()),
                );
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    expected,
                    "source{source} spell{} cancel{} {size:?} frame{index}",
                    case["spell"],
                    case["cancel"],
                );
                if case["spell"] == true && index == 5 {
                    assert_eq!(panel.spell_first[3], 0);
                    assert!(panel.spell_description.is_empty());
                    assert!(panel.spell_hover[3].is_none());
                }
                assert_eq!(panel.selected_source(), Some(source));
                assert!(panel.pending.is_none());
                assert_eq!(
                    commands.battle().actor(source).unwrap().vitals.current.mp,
                    100
                );
                assert_eq!(
                    commands.battle().timeline().meter(source).unwrap().held(),
                    frame["held"].as_bool().unwrap()
                );
            }
        }
    }

    fn check_original_defend_selector(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        let (_, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let camera = radiance::scene::Camera::new();
        let anchor = radiance::math::Vec3::new(0., 0., -100.);
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        for case in native["cases"].as_array().unwrap() {
            assert_eq!(case["action_callback"], 0x515760, "native defend routing");
            let source = case["source"].as_u64().unwrap() as usize;
            let mut commands = BattleCommands::new(BattleState::new(
                std::array::from_fn(|slot| {
                    if slot == source {
                        original.battle().actor(0).cloned()
                    } else if slot >= 5 {
                        original.battle().actor(slot).cloned()
                    } else {
                        None
                    }
                }),
                Opening::PartyReady,
                6,
                0,
            ));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            assert!(panel.select_source(&commands, source));
            assert!(commands.set_selection_source(Some(source)));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let mut queued = None;
            for frame in 0..8 {
                let click = frame == 1 || frame == 2;
                context
                    .io_mut()
                    .add_mouse_pos_event(if (1..=5).contains(&frame) {
                        [origin[0] + 144. * scale, origin[1] + 392. * scale]
                    } else {
                        [size[0] - 1., 100.]
                    });
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, click);
                let ui = context.frame();
                panel.draw_with_actor_idle(ui, &commands, &names, [true; ACTOR_SLOTS], true, None);
                panel.draw_scene_label(ui, &commands, &camera, source, anchor);
                let draw = context.render();
                let phase = if frame < 5 {
                    "before"
                } else if frame < 7 {
                    "pending"
                } else {
                    "deactivated"
                };
                assert_eq!(
                    panel
                        .scene_label(&commands, &camera, size, source, anchor)
                        .is_some(),
                    case[phase]["label"] == 1,
                    "{case} {size:?} frame{frame}",
                );
                let marker_origin = [origin[0] + 656. * scale, origin[1] + 8. * scale];
                let marker_color = if case[phase]["label"] == 1 {
                    [200, 200, 200, 255]
                } else {
                    [255; 4]
                };
                assert!(
                    draw.draw_lists().any(|list| {
                        list.vtx_buffer().iter().any(|vertex| {
                            (vertex.pos[0] - marker_origin[0]).abs() < 0.1
                                && (vertex.pos[1] - marker_origin[1]).abs() < 0.1
                                && vertex.col == marker_color
                        })
                    }),
                    "{case} {size:?} frame{frame} initiative tint"
                );
                let wheel_origin =
                    [origin[0] + 10. * scale, origin[1] + 225. * scale].map(f32::floor);
                let visible = draw.draw_lists().any(|list| {
                    list.vtx_buffer().iter().any(|vertex| {
                        (vertex.pos[0] - wheel_origin[0]).abs() < 0.1
                            && (vertex.pos[1] - wheel_origin[1]).abs() < 0.1
                    })
                });
                assert_eq!(
                    visible,
                    case[phase]["visible"] == 1,
                    "{case} {size:?} frame{frame}"
                );
                if frame == 5 || frame == 6 {
                    assert_eq!(panel.pending, Some(BattleUiCommand::Defend { source }));
                    assert_eq!(panel.selected_scene_actors(&commands), [false; ACTOR_SLOTS]);
                }
                assert!(commands.battle().timeline().meter(source).unwrap().held());
                assert!(!commands.battle().actor(source).unwrap().vitals.defending);
                if frame == 6 {
                    if case.get("started").is_some() {
                        queued = panel.apply_pending(&mut commands).unwrap();
                        assert!(commands.set_selection_source(None));
                    } else {
                        assert_eq!(
                            panel.take_pending(),
                            Some(BattleUiCommand::Defend { source })
                        );
                    }
                }
            }
            if let Some(id) = queued {
                commands.advance_to(0.).unwrap();
                for phase in ["started", "activated", "expired"] {
                    match phase {
                        "activated" => commands.activate_defend(id).unwrap(),
                        "expired" => {
                            commands
                                .battle_mut_for_test()
                                .timeline_mut()
                                .set_progress(source, 11500, 0, false);
                            commands.advance_to(0.).unwrap();
                        }
                        _ => {}
                    }
                    let meter = commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        serde_json::json!({
                            "ready": meter.ready,
                            "held": meter.held(),
                            "defending": commands.battle().actor(source).unwrap().vitals.defending,
                            "active": commands.defend_presentation_source(id).is_ok(),
                        }),
                        case[phase],
                        "{case} {phase}",
                    );
                    panel.draw(context.frame(), &commands, &names);
                    let draw = context.render();
                    assert!(
                        panel
                            .scene_label(&commands, &camera, size, source, anchor)
                            .is_none()
                    );
                    let x = if phase == "expired" { 656. } else { 460. };
                    let marker_origin = [origin[0] + x * scale, origin[1] + 8. * scale];
                    assert!(
                        draw.draw_lists().any(|list| {
                            list.vtx_buffer().iter().any(|vertex| {
                                (vertex.pos[0] - marker_origin[0]).abs() < 0.1
                                    && (vertex.pos[1] - marker_origin[1]).abs() < 0.1
                                    && vertex.col == [255; 4]
                            })
                        }),
                        "{case} {phase} initiative reset"
                    );
                }
            }
        }
    }

    fn check_original_selector_rejection(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;
        let (data, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["rejected"] == true)
        {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell"] == true;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &data));
            let commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot < 5 {
                            (slot != (source + 1) % 5)
                                .then(|| original.battle().actor(0).unwrap().clone())
                        } else {
                            original.battle().actor(slot).cloned()
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            panel.spell_tabs = [3; 5];
            assert!(panel.select_source(&commands, source));
            if spell {
                assert!(panel.open_spells(&commands));
                assert!(panel.begin_spell(&commands, 301));
            } else {
                assert!(panel.begin_attack(&commands));
            }
            assert!(panel.choose_target(&commands, 5));
            let command = panel.take_pending().unwrap();
            panel.restore_rejected_command(&commands, command, [true; ACTOR_SLOTS]);
            assert_eq!(panel.selected_source(), Some(source));
            assert_eq!(panel.selecting_spell, spell);
            assert!(!panel.selecting_target);
            assert!(panel.pending.is_none());
            let callback = case["returned"]["callback"].as_u64().unwrap();
            assert_eq!(
                callback,
                if panel.selecting_spell {
                    0x4DCF80
                } else {
                    0x4DC7A0
                }
            );
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([size[0] - 1., 100.]);
            for index in 0..3 {
                panel.select_ready_source(&commands, [true; ACTOR_SLOTS]);
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selected_source(), Some(source));
                assert_eq!(panel.selecting_spell, spell);
                assert!(!panel.selecting_target);
                assert_eq!(panel.spell_tabs, [3; 5]);
                assert_eq!(panel.spell_hover, [None; 6]);
                assert_eq!(panel.spell_first, [0; 6]);
                assert!(panel.spell_description.is_empty());
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    if index == 0 { vec!["wa003"] } else { vec![] },
                    "{case} {size:?}"
                );
                assert!(commands.ready_actors().any(|slot| slot == source));
                assert_eq!(
                    commands.battle().actor(source).unwrap().vitals.current.mp,
                    100
                );
            }
            panel.cancel();
            panel.restore_rejected_command(&commands, command, [false; ACTOR_SLOTS]);
            assert_eq!(panel.selected_source(), None);
            assert!(panel.take_audio().is_empty());
        }
    }

    fn check_original_spell_tab_memory(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;
        let (data, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &data));
            let commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot < 5 {
                            (slot != (source + 1) % 5)
                                .then(|| original.battle().actor(0).unwrap().clone())
                        } else {
                            original.battle().actor(slot).cloned()
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            panel.spell_tabs =
                std::array::from_fn(|slot| case["before"][slot].as_u64().unwrap() as usize);
            assert!(panel.select_source(&commands, source));
            assert!(panel.open_spells(&commands));
            let groups =
                spell_selection::rows(&data, commands.battle().party_magic().unwrap(), source);
            panel.select_spell_tab(&commands, &groups, case["group"].as_u64().unwrap() as usize);
            let saved = std::array::from_fn(|slot| case["saved"][slot].as_u64().unwrap() as usize);
            assert_eq!(panel.spell_tabs, saved);
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([size[0] - 1., 100.]);
            for (index, down) in [false, true, true].into_iter().enumerate() {
                context.io_mut().add_key_event(imgui::Key::Escape, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selecting_spell, index < 2);
                assert_eq!(panel.spell_tabs, saved);
                assert!(panel.take_audio().is_empty());
            }
            assert!(panel.open_spells(&commands));
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.selecting_spell);
            assert_eq!(
                panel.spell_tabs,
                std::array::from_fn(|slot| { case["returned"][slot].as_u64().unwrap() as usize })
            );
            assert!(panel.spell_description.is_empty());
            assert_eq!(panel.spell_first, [0; 6]);
            assert_eq!(panel.spell_hover, [None; 6]);
            assert!(panel.pending.is_none());
            assert!(panel.take_audio().is_empty());
            assert!(commands.ready_actors().any(|slot| slot == source));
            assert_eq!(
                commands.battle().actor(source).unwrap().vitals.current.mp,
                100
            );
        }
    }

    fn check_original_ready_source(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        let (_, original) = spell_commands();
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap().iter().filter(|case| {
            let actors = case["actors"].as_array().unwrap();
            // Supplied five-character parties exceed the owned HUD's admission.
            actors.iter().filter(|actor| !actor.is_null()).count() <= 4
                && actors.iter().all(|actor| {
                    actor.is_null() || (actor["removed"] == false && actor["meter_enabled"] == true)
                })
        }) {
            let actors = std::array::from_fn(|slot| {
                if slot >= 5 {
                    return original.battle().actor(slot).cloned();
                }
                let input = &case["actors"][slot];
                (!input.is_null()).then(|| {
                    let mut actor = original.battle().actor(0).unwrap().clone();
                    actor.vitals.enabled = input["enabled"] == true;
                    if !actor.vitals.enabled {
                        actor.vitals.current.hp = 0;
                    }
                    actor
                })
            });
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 0);
            for slot in 0..5 {
                if !case["actors"][slot].is_null() {
                    assert!(battle.timeline_mut().set_progress(
                        slot,
                        case["actors"][slot]["ready"].as_i64().unwrap() as i32,
                        0,
                        false,
                    ));
                }
            }
            let mut commands = BattleCommands::new(battle);
            commands.set_active(case["blocked"] != true);
            let idle =
                std::array::from_fn(|slot| slot >= 5 || case["actors"][slot]["idle"] == true);
            let mut panel = BattleUi::default();
            panel.select_ready_source(&commands, idle);
            assert_eq!(
                panel.selected_source(),
                None,
                "fallback must stay caller-driven"
            );
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            let expected = case["selected"].as_u64().map(|source| source as usize);
            let before: [_; ACTOR_SLOTS] = std::array::from_fn(|slot| {
                commands
                    .battle()
                    .actor(slot)
                    .map(|actor| actor.vitals.clone())
            });
            let ready: Vec<_> = commands.ready_actors().collect();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([size[0] - 1., 100.]);
            for index in 0..3 {
                panel.select_ready_source(&commands, idle);
                panel.draw_with_actor_idle(context.frame(), &commands, &names, idle, false, None);
                context.render();
                assert_eq!(panel.selected_source(), expected, "{case} {size:?}");
                assert_eq!(
                    panel.selected_scene_actors(&commands),
                    std::array::from_fn(|slot| expected == Some(slot)),
                );
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    if index == 0 && expected.is_some() {
                        vec!["wa003"]
                    } else {
                        vec![]
                    },
                    "{case} frame{index} {size:?}"
                );
                assert!(panel.pending.is_none());
                assert_eq!(
                    std::array::from_fn::<_, ACTOR_SLOTS, _>(|slot| {
                        commands
                            .battle()
                            .actor(slot)
                            .map(|actor| actor.vitals.clone())
                    }),
                    before,
                );
                assert_eq!(commands.ready_actors().collect::<Vec<_>>(), ready);
            }
            if let Some(source) = expected {
                assert!(panel.begin_attack(&commands));
                panel.select_ready_source(&commands, idle);
                assert!(
                    panel.selecting_target,
                    "automatic selection must not reset target input"
                );
                assert_eq!(panel.selected_source(), Some(source));
            }
        }
        for unsupported in ["removed", "turn-effects"] {
            let mut actor = original.battle().actor(0).unwrap().clone();
            actor.vitals.removed = unsupported == "removed";
            actor.unsupported_turn_effects = unsupported == "turn-effects";
            let commands = BattleCommands::new(BattleState::new(
                std::array::from_fn(|slot| {
                    if slot == 0 {
                        Some(actor.clone())
                    } else {
                        original.battle().actor(slot).filter(|_| slot >= 5).cloned()
                    }
                }),
                Opening::PartyReady,
                6,
                0,
            ));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.select_ready_source(&commands, [true; ACTOR_SLOTS]);
            assert_eq!(panel.selected_source(), None, "{unsupported}");
        }
    }

    fn check_original_wheel_entry(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        use crate::openpal3::states::magic::MagicState;
        let (data, original) = spell_commands();
        let models = std::array::from_fn(|_| "101".to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 301, &data));
            let commands = BattleCommands::new(
                BattleState::new(
                    std::array::from_fn(|slot| {
                        if slot == source {
                            original.battle().actor(0).cloned()
                        } else if slot >= 5 {
                            original.battle().actor(slot).cloned()
                        } else {
                            None
                        }
                    }),
                    Opening::PartyReady,
                    6,
                    0,
                )
                .with_party_magic(magic),
            );
            for (spell, right) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut panel = BattleUi::default();
                panel.set_skin(skin.clone(), &commands, &models).unwrap();
                panel.enable_player_spells(data.clone());
                assert!(panel.select_source(&commands, source));
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                context.io_mut().add_mouse_pos_event([size[0] - 10., 100.]);
                for frame in case["frames"].as_array().unwrap() {
                    panel.draw(context.frame(), &commands, &names);
                    context.render();
                    assert_eq!(
                        panel
                            .take_audio()
                            .iter()
                            .map(|cue| cue.name.as_str())
                            .collect::<Vec<_>>(),
                        frame["audio"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|cue| cue["name"].as_str().unwrap())
                            .collect::<Vec<_>>(),
                        "{case} {size:?}"
                    );
                }
                if spell {
                    assert!(panel.open_spells(&commands));
                } else {
                    assert!(panel.begin_attack(&commands));
                }
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert!(panel.take_audio().is_empty());
                let scale = (size[0] / 800.).min(size[1] / 600.);
                context.io_mut().add_mouse_pos_event([
                    (size[0] - 800. * scale) / 2. + 35. * scale,
                    (size[1] - 600. * scale) / 2. + 401. * scale,
                ]);
                for (index, down) in [false, true, true, true, false, false]
                    .into_iter()
                    .enumerate()
                {
                    context
                        .io_mut()
                        .add_key_event(imgui::Key::Escape, down && !right);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Right, down && right);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    panel.draw_with_actor_idle(
                        context.frame(),
                        &commands,
                        &names,
                        [true; ACTOR_SLOTS],
                        true,
                        Some([false; ACTOR_SLOTS]),
                    );
                    context.render();
                    assert_eq!(panel.selecting_target, !spell && index < 2);
                    assert_eq!(panel.selecting_spell, spell && index < 2);
                    assert_eq!(panel.selected_source(), Some(source));
                    assert!(panel.pending.is_none());
                    assert_eq!(
                        panel
                            .take_audio()
                            .iter()
                            .map(|cue| cue.name.as_str())
                            .collect::<Vec<_>>(),
                        if index == 3 {
                            case[if spell { "spell_audio" } else { "attack_audio" }]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|cue| cue["name"].as_str().unwrap())
                                .collect::<Vec<_>>()
                        } else {
                            vec![]
                        },
                        "{case} frame{index} spell{spell} {size:?}"
                    );
                    assert!(commands.ready_actors().any(|slot| slot == source));
                    assert_eq!(
                        commands.battle().actor(source).unwrap().vitals.current.mp,
                        100
                    );
                }
            }
        }
    }

    fn check_original_tab_root(skin: Rc<BattleUiSkin>, native: &serde_json::Value, size: [f32; 2]) {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        let (template, original) = spell_commands();
        let definitions: Vec<_> = (0..6)
            .flat_map(|tab| {
                (0..8).map({
                    let template = template.clone();
                    move |row| {
                        let mut spell = template.magic(301).unwrap().clone();
                        spell.id = 301 + tab * 10 + row;
                        spell.elements = [false; 5];
                        if tab == 5 {
                            spell.elements[0] = true;
                            spell.elements[1] = true;
                        } else {
                            spell.elements[[0, 1, 3, 2, 4][tab as usize]] = true;
                        }
                        if row == 7 {
                            spell.conditions[0] = 1;
                        }
                        spell
                    }
                })
            })
            .collect();
        let data = Rc::new(test_data_with_magic(&definitions));
        let mut magic = MagicState::default();
        for spell in &definitions {
            assert!(magic.learn(0, spell.id, &data));
        }
        let commands = BattleCommands::new(
            BattleState::new(
                std::array::from_fn(|slot| original.battle().actor(slot).cloned()),
                Opening::PartyReady,
                6,
                0,
            )
            .with_party_magic(magic),
        );
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        for case in native["cases"].as_array().unwrap() {
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data.clone());
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            for _ in 0..2 {
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
            }
            let first = case["first"].as_u64().unwrap() as usize;
            for tab in 0..6 {
                panel.spell_scroll[tab].update(8, [-1, -1], 0, false, false, 0.);
                for _ in 0..first {
                    panel.spell_scroll[tab].keyboard_shift(true);
                }
                panel.spell_first[tab] = first;
                panel.spell_hover[tab] = case["retained"].as_u64().map(|v| v as usize);
            }
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 2. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 278. * scale).floor(),
            ];
            let mut open = true;
            for frame in case["steps"].as_array().unwrap() {
                let point = frame["mouse"].as_array().unwrap();
                context.io_mut().delta_time = 0.016;
                context.io_mut().add_mouse_pos_event([
                    (origin[0] + point[0].as_f64().unwrap() as f32 * scale).ceil(),
                    (origin[1] + point[1].as_f64().unwrap() as f32 * scale).ceil(),
                ]);
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Left,
                    frame["left"].as_bool().unwrap(),
                );
                context
                    .io_mut()
                    .add_key_event(imgui::Key::Escape, frame["escape"].as_bool().unwrap());
                let wheel_return = !open && panel.command_source.is_none();
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
                if frame["mailbox"][3] == 1 && frame["mailbox"][1] == u32::MAX {
                    open = false;
                }
                assert_eq!(panel.selecting_spell, open, "{case}: {frame} {size:?}");
                assert_eq!(panel.spell_tabs[0], frame["tab"].as_u64().unwrap() as usize);
                for tab in 0..6 {
                    assert_eq!(
                        panel.spell_hover[tab],
                        frame["rows"][tab].as_u64().map(|row| row as usize),
                        "{case}: {frame} tab {tab} {size:?}"
                    );
                    assert_eq!(
                        panel.spell_first[tab],
                        frame["firsts"][tab].as_u64().unwrap() as usize,
                        "{case}: {frame} tab {tab} {size:?}"
                    );
                }
                let mut expected: Vec<_> = frame["audio"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cue| cue["name"].as_str().unwrap())
                    .collect();
                if wheel_return {
                    expected.insert(0, "wa003");
                }
                assert_eq!(
                    panel
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    expected,
                    "{case}: {frame} {size:?}"
                );
                assert!(!panel.selecting_target);
                assert!(panel.pending.is_none());
                assert!(commands.ready_actors().any(|slot| slot == 0));
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            }
        }
    }

    fn check_original_spell_root(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["permitted"] == true)
        {
            let (data, mut commands) = scrolling_spell_commands();
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data);
            let before = serde_json::to_value(commands.battle().party_magic().unwrap()).unwrap();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 2. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 278. * scale).floor(),
            ];
            assert!(panel.select_source(&commands, 0));
            assert!(panel.open_spells(&commands));
            panel.spell_tabs[0] = 3;
            for _ in 0..2 {
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
            }
            let first = case["first"].as_u64().unwrap() as usize;
            panel.spell_first[3] = first;
            panel.spell_scroll[3].first = first;
            panel.spell_hover[3] = Some(0);
            let initial_mp = case["current_mp"].as_i64().unwrap_or(100) as i32;
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(0)
                .unwrap()
                .vitals
                .current
                .mp = initial_mp;
            for frame in case["steps"].as_array().unwrap() {
                let mp = frame["current_mp"]
                    .as_i64()
                    .unwrap_or(i64::from(initial_mp)) as i32;
                commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(0)
                    .unwrap()
                    .vitals
                    .current
                    .mp = mp;
                if frame["visible"].as_bool().unwrap_or(true) {
                    if panel.selecting_target {
                        panel.back();
                        assert_eq!(
                            panel.take_audio(),
                            [super::super::audio_playback::AudioCue {
                                name: "wa003".into(),
                            }]
                        );
                    }
                    if panel.source.is_none() {
                        assert!(panel.select_source(&commands, 0));
                    }
                    if !panel.selecting_spell {
                        assert!(panel.open_spells(&commands));
                        let first = case["first"].as_u64().unwrap() as usize;
                        panel.spell_tabs[0] = 3;
                        panel.spell_first[3] = first;
                        panel.spell_scroll[3].first = first;
                        panel.spell_hover[3] = Some(0);
                    }
                } else {
                    panel.cancel();
                }
                let point = frame["mouse"].as_array().map_or([100., 10.], |v| {
                    [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
                });
                context.io_mut().delta_time = 0.016;
                context.io_mut().add_mouse_pos_event([
                    (origin[0] + (39. + point[0]) * scale).ceil(),
                    (origin[1] + (78. + point[1]) * scale).ceil(),
                ]);
                for (button, key) in [
                    (imgui::MouseButton::Left, "left"),
                    (imgui::MouseButton::Right, "right"),
                ] {
                    context
                        .io_mut()
                        .add_mouse_button_event(button, frame[key].as_bool().unwrap_or(false));
                }
                for (key, field) in [
                    (imgui::Key::Escape, "escape"),
                    (imgui::Key::UpArrow, "up"),
                    (imgui::Key::DownArrow, "down"),
                    (imgui::Key::Enter, "confirm"),
                ] {
                    context
                        .io_mut()
                        .add_key_event(key, frame[field].as_bool().unwrap_or(false));
                }
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
                let queued = frame["mailbox"][3] == 1;
                let canceled = queued && frame["mailbox"][1] == u32::MAX;
                let spell = (queued && !canceled && frame["mailbox"][2] == 0)
                    .then(|| 301 + frame["mailbox"][1].as_u64().unwrap() as u32);
                assert_eq!(panel.spell, spell, "{case}: {frame} {size:?}");
                assert_eq!(panel.selecting_target, spell.is_some(), "{frame}");
                assert_eq!(
                    panel.selecting_spell,
                    frame["visible"].as_bool().unwrap_or(true) && !canceled && spell.is_none(),
                    "{case}: {frame} {size:?}"
                );
                if let Some(visible) = frame["selector"]["visible"].as_i64() {
                    assert_eq!(panel.selecting_spell, visible != 0, "{frame} {size:?}");
                }
                if case["steps"][2]["selector"]["visible"] == 1 {
                    assert_eq!(
                        panel.spell_description.is_empty(),
                        frame["selector"]["description"]
                            .as_str()
                            .unwrap()
                            .is_empty(),
                        "{frame} {size:?}",
                    );
                }
                let audio: Vec<_> = panel.take_audio().into_iter().map(|cue| cue.name).collect();
                let expected: Vec<_> = frame["audio"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cue| cue["name"].as_str().unwrap())
                    .collect();
                assert_eq!(audio, expected, "{frame} {size:?}");
                assert!(panel.pending.is_none());
                assert!(commands.ready_actors().any(|slot| slot == 0));
                assert_eq!(
                    serde_json::to_value(commands.battle().party_magic().unwrap()).unwrap(),
                    before
                );
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, mp);
                assert_eq!(commands.battle().rng().draws(), 0);
            }
        }
        for right in [false, true] {
            let (data, commands) = spell_commands();
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            context.io_mut().add_mouse_pos_event([size[0] - 10., 20.]);
            for (index, down) in [
                false, true, true, true, true, false, false, true, true, true,
            ]
            .into_iter()
            .enumerate()
            {
                if index == 3 {
                    assert!(panel.open_spells(&commands));
                }
                if right {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Right, down);
                } else {
                    context.io_mut().add_key_event(imgui::Key::Escape, down);
                }
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
                assert_eq!(panel.selected_source(), Some(0), "{index} {right} {size:?}");
                assert_eq!(
                    panel.selecting_spell,
                    index >= 3 && (right || index < 8),
                    "{index}"
                );
                assert!(panel.pending.is_none());
                assert_eq!(
                    panel.take_audio(),
                    if index == 0 || (!right && index == 9) {
                        vec![super::super::audio_playback::AudioCue {
                            name: "wa003".into(),
                        }]
                    } else {
                        vec![]
                    }
                );
            }
        }
    }

    fn check_original_wheel_ui(skin: Rc<BattleUiSkin>, native: &serde_json::Value, size: [f32; 2]) {
        let ids = [
            0x103, 0x104, 0x105, 0x106, 0x108, 0x10a, 0x10b, 0x10c, 0x109,
        ];
        for case in native["wheel_cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| {
                (0..9).all(|i| case["enabled"][i] == matches!(i, 0 | 2 | 8))
                    && case["steps"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|f| f["input_enabled"].as_bool().unwrap_or(true))
            })
        {
            let (data, commands) = spell_commands();
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data);
            let before = serde_json::to_value(commands.battle().party_magic().unwrap()).unwrap();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
            ];
            for _ in 0..2 {
                context.frame();
                context.render();
            }
            for frame in case["steps"].as_array().unwrap() {
                let mut opened = false;
                if frame["visible"].as_bool().unwrap_or(true) {
                    if panel.source.is_none() {
                        assert!(panel.select_source(&commands, 0));
                        opened = true;
                    }
                } else {
                    panel.cancel();
                }
                let point = frame["mouse"].as_array().map_or([76., 179.], |v| {
                    [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
                });
                context.io_mut().delta_time =
                    frame["milliseconds"].as_f64().unwrap_or(16.) as f32 / 1000.;
                context.io_mut().add_mouse_pos_event([
                    (origin[0] + point[0] * scale).ceil(),
                    (origin[1] + point[1] * scale).ceil(),
                ]);
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Left,
                    frame["down"].as_bool().unwrap_or(false),
                );
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    true,
                    None,
                );
                context.render();
                assert_eq!(
                    panel.command_buttons.states,
                    std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                    "{frame} {size:?}"
                );
                let sounds: Vec<_> = panel.take_audio().into_iter().map(|cue| cue.name).collect();
                let mut expected: Vec<_> = frame["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["kind"] == "sound")
                    .map(|e| e["name"].as_str().unwrap())
                    .collect();
                if opened {
                    expected.insert(0, "wa003");
                }
                if frame["mailbox"][3] == 1 && frame["mailbox"][0] == 0x105 {
                    expected.push("wa003");
                }
                assert_eq!(sounds, expected, "{frame} {size:?}");
                let chosen = (frame["mailbox"][3] == 1).then(|| {
                    ids.iter()
                        .position(|&id| frame["mailbox"][0].as_u64().unwrap() == id)
                        .unwrap()
                });
                assert_eq!(panel.selecting_target, chosen == Some(0), "{frame}");
                assert_eq!(panel.selecting_spell, chosen == Some(2), "{frame}");
                assert_eq!(
                    panel.pending,
                    (chosen == Some(8)).then_some(BattleUiCommand::Defend { source: 0 }),
                    "{frame}"
                );
                assert!(commands.ready_actors().any(|slot| slot == 0));
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
                assert_eq!(
                    serde_json::to_value(commands.battle().party_magic().unwrap()).unwrap(),
                    before
                );
                if panel.pending.is_some() {
                    panel.take_pending();
                } else if panel.selecting_target || panel.selecting_spell {
                    panel.back();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_COMBINED_ACTION_ORACLE"]
    fn shipped_combined_spell_row_rejects_normal_casting_without_spending_resources() {
        use crate::openpal3::{
            asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory,
            states::magic::MagicState,
        };
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let data = assets.stats_data();
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMBINED_ACTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        let baseline = commands(false);
        let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let controls = native["controls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| {
                (case["candidate"] == 507 || case["candidate"] == 509)
                    && (case["kind"] == "eligible"
                        || (case["kind"] == "wrong-formation" && case["participant"] == 0))
            })
            .collect::<Vec<_>>();
        assert_eq!(controls.len(), 4);
        for case in controls {
            let spell = case["action"].as_u64().unwrap() as u32;
            let combined = case["candidate"].as_u64().unwrap() as u32;
            let tab = if spell == 309 { 1 } else { 4 };
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let actors = std::array::from_fn(|slot| {
                    if slot >= 5 {
                        return baseline.battle().actor(slot).cloned();
                    }
                    let expected = &case["actors"][slot];
                    if expected["present"] != true {
                        return None;
                    }
                    let mut actor = baseline.battle().actor(0).unwrap().clone();
                    actor.role_id = Some(expected["role"].as_u64().unwrap() as u32);
                    actor.formation = expected["formation"].as_i64().unwrap() as i32;
                    actor.weapon_subtype = expected["weapon"].as_u64().unwrap() as u8;
                    actor.poison.active = std::array::from_fn(|i| expected["poison"][i] == true);
                    actor.vitals.current.mp = 1000;
                    actor.vitals.maximum.mp = 1000;
                    Some(actor)
                });
                let mut magic = MagicState::default();
                assert!(magic.learn(0, spell, &data));
                let mut commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 1, 0)
                        .with_party_magic(magic.clone())
                        .with_combined_actions(&data),
                );
                let mut panel = BattleUi::default();
                panel.set_skin(skin.clone(), &commands, &models).unwrap();
                panel.enable_player_spells(data.clone());
                assert!(panel.select_source(&commands, 0));
                assert!(commands.set_selection_source(Some(0)));
                assert!(panel.open_spells(&commands));
                panel.spell_tabs[0] = tab;
                let rows =
                    spell_selection::rows(&data, commands.battle().party_magic().unwrap(), 0);
                assert_eq!(rows[tab].len(), 1);
                assert_eq!(rows[tab][0].definition.id, spell);
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().delta_time = 0.016;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                for frame in 0..16 {
                    panel.now = (frame + 1) as f32 * 0.016;
                    context.io_mut().add_mouse_pos_event([
                        canvas[0]
                            + (spell_selection::PANEL[0] + spell_selection::LIST[0] + 80.) * scale,
                        canvas[1]
                            + (spell_selection::PANEL[1] + spell_selection::LIST[1] + 10.) * scale,
                    ]);
                    context.io_mut().add_mouse_button_event(
                        imgui::MouseButton::Left,
                        (13..=14).contains(&frame),
                    );
                    panel.draw_with_actor_idle(
                        context.frame(),
                        &commands,
                        &names,
                        [true; ACTOR_SLOTS],
                        true,
                        None,
                    );
                    assert!(context.render().total_vtx_count > 0);
                    assert!(panel.pending.is_none());
                }
                let blocked = case["eligible"] == true;
                assert_eq!(panel.spell, (!blocked).then_some(spell), "{case} {size:?}");
                assert_eq!(panel.selecting_spell, blocked);
                let queued = commands.queue_player_spell(0, spell, SpellTargets::Single(5), &data);
                if blocked {
                    assert_eq!(
                        queued,
                        Err(CommandError::UnsupportedCombinedAction(combined))
                    );
                } else {
                    assert!(queued.is_ok());
                }
                let meter = commands.battle().timeline().meter(0).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (11500, 0, false, true)
                );
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 1000);
                assert_eq!(commands.battle().party_magic().unwrap(), &magic);
            }
        }
    }

    fn check_shipped_target_frame_oracles(variables: &[&str]) {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        for variable in variables {
            let path = std::env::var(variable).unwrap();
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and all three PAL3_ENTRY_* command-frame oracles"]
    fn shipped_entry_owned_commands_match_original_frame_order() {
        check_shipped_target_frame_oracles(&[
            "PAL3_ENTRY_SPELL_PREPARATION_ORACLE",
            "PAL3_ENTRY_ATTACK_INITIALIZATION_ORACLE",
            "PAL3_ENTRY_SPELL_CAST_ORACLE",
        ]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_TARGET_INVALIDATION_ORACLE"]
    fn shipped_target_invalidation_matches_original_frames() {
        check_shipped_target_frame_oracles(&["PAL3_TARGET_INVALIDATION_ORACLE"]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_GROUP_TARGET_INVALIDATION_ORACLE"]
    fn shipped_group_target_masks_match_original_frames() {
        check_shipped_target_frame_oracles(&["PAL3_GROUP_TARGET_INVALIDATION_ORACLE"]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_FATAL_SOURCE_SELECTOR_ORACLE"]
    fn shipped_fatal_source_selector_matches_original_frames() {
        check_shipped_target_frame_oracles(&["PAL3_FATAL_SOURCE_SELECTOR_ORACLE"]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and fatal transition/wheel input oracles"]
    fn shipped_fatal_source_transitions_match_original_frames() {
        check_shipped_target_frame_oracles(&[
            "PAL3_FATAL_SOURCE_TRANSITION_ORACLE",
            "PAL3_FATAL_WHEEL_INPUT_ORACLE",
            "PAL3_FATAL_MAGIC_WHEEL_INPUT_ORACLE",
            "PAL3_FATAL_CANCEL_RETURN_ORACLE",
        ]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_FATAL_DEFEND_WHEEL_ORACLE"]
    fn shipped_fatal_defend_wheel_matches_original_frames() {
        check_shipped_target_frame_oracles(&["PAL3_FATAL_DEFEND_WHEEL_ORACLE"]);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_HOVER_CANCEL_ORACLE"]
    fn shipped_spell_hover_notifications_override_parent_cancel() {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_HOVER_CANCEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            check_original_spell_root(skin.clone(), &native, size);
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_spell_panel_tabs_rows_and_cancel_defer_the_supported_command() {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        if let Ok(path) = std::env::var("PAL3_COMMAND_BUTTON_INPUT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_wheel_ui(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_ROOT_INPUT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_spell_root(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_TAB_ROOT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_tab_root(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_ENTRY_AUDIO_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_spell_entry(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_WHEEL_ENTRY_AUDIO_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_wheel_entry(skin.clone(), &native, size);
            }
            if let Ok(path) = std::env::var("PAL3_READY_SOURCE_ORACLE") {
                let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                    check_original_ready_source(skin.clone(), &native, size);
                }
                if let Ok(path) = std::env::var("PAL3_SPELL_TAB_MEMORY_ORACLE") {
                    let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                        check_original_spell_tab_memory(skin.clone(), &native, size);
                    }
                    if let Ok(path) = std::env::var("PAL3_SELECTOR_REJECTION_ORACLE") {
                        let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                            check_original_selector_rejection(skin.clone(), &native, size);
                        }
                    }
                }
            }
        }
        if let Ok(path) = std::env::var("PAL3_SELECTOR_DISPATCH_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_selector_dispatch(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_TARGET_FRAME_PAINT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_PLAYER_MANAGER_FRAME_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_MANAGER_PREPARATION_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_CAST_SLOT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_GUARD_SPELL_CAST_SLOT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_ATTACK_MANAGER_INITIALIZATION_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_TARGET_FRAME_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_target_frame_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_WHEEL_TRANSITION_PAINT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_wheel_transition_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_WHEEL_DEFEND_PAINT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_defend_paint(skin.clone(), &native, size);
            }
        }
        if let Ok(path) = std::env::var("PAL3_DEFEND_SELECTOR_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_defend_selector(skin.clone(), &native, size);
            }
            if let Ok(path) = std::env::var("PAL3_DEFEND_CONSUMER_ORACLE") {
                let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                    check_original_defend_selector(skin.clone(), &native, size);
                }
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_INPUT_MAILBOX_ORACLE") {
            let native: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                for case in native["cases"].as_array().unwrap() {
                    check_spell_input_mailbox(Some(skin.clone()), size, case);
                }
            }
            if let Ok(path) = std::env::var("PAL3_TARGET_PHYSICAL_INPUT_ORACLE") {
                let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                    check_physical_target_input(skin.clone(), &native, size);
                }
            }
        }
        if let Ok(path) = std::env::var("PAL3_SPELL_PHYSICAL_MOUSE_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_physical_spell_mouse(skin.clone(), &native, size);
            }
        }
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let (data, mut commands) = spell_commands();
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.enable_player_spells(data);
            assert!(panel.select_source(&commands, 0));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let wheel = [
                (size[0] - 800. * scale) / 2. + 10. * scale,
                (size[1] - 600. * scale) / 2. + 225. * scale,
            ];
            context
                .io_mut()
                .add_mouse_pos_event([wheel[0] + 25. * scale, wheel[1] + 176. * scale]);
            for down in [false, true, false, false, false] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert!(panel.selecting_spell);
            panel.draw(context.frame(), &commands, &names);
            let draw = context.render();
            assert_eq!(
                panel.take_audio(),
                [
                    super::super::audio_playback::AudioCue {
                        name: "wa003".into()
                    },
                    super::super::audio_playback::AudioCue {
                        name: "wa001".into()
                    },
                    super::super::audio_playback::AudioCue {
                        name: "wa003".into()
                    }
                ]
            );
            assert!(panel.take_audio().is_empty());
            let root = [
                (canvas[0] + 2. * scale).floor(),
                (canvas[1] + 278. * scale).floor(),
            ];
            let expected = [[0., 0.], [249., 0.], [249., 206.], [0., 206.]]
                .map(|point| [root[0] + point[0] * scale, root[1] + point[1] * scale]);
            assert!(
                draw.draw_lists().any(|list| list
                    .vtx_buffer()
                    .windows(4)
                    .any(|vertices| { vertices.iter().map(|vertex| vertex.pos).eq(expected) })),
                "native root rectangle missing at {size:?}"
            );
            panel.spell_hover[3] = Some(0);
            for (index, point) in [[154., 321.], [154., 321.], [110., 411.5], [110., 392.5]]
                .into_iter()
                .enumerate()
            {
                for _ in 0..8 {
                    panel.draw(context.frame(), &commands, &names);
                    context.render();
                }
                context.io_mut().add_mouse_pos_event([
                    canvas[0] + point[0] * scale,
                    canvas[1] + point[1] * scale,
                ]);
                for down in [false, true, false] {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    panel.draw(context.frame(), &commands, &names);
                    context.render();
                }
                assert_eq!(panel.spell_tabs[0], 3);
                assert!(panel.pending.is_none());
                if index < 2 {
                    assert_eq!(
                        panel.spell_description,
                        if index == 0 { "effect-301" } else { "" },
                        "retained hidden row versus cleared active row"
                    );
                }
                if point[1] == 411.5 {
                    assert!(panel.selecting_spell, "unsupported row was enabled");
                }
                let expected = match point[1] {
                    321. => Some("wa001"),
                    392.5 => Some("wa002"),
                    _ => None,
                };
                assert_eq!(
                    panel.take_audio(),
                    expected
                        .into_iter()
                        .map(|name| super::super::audio_playback::AudioCue { name: name.into() })
                        .collect::<Vec<_>>(),
                    "tab/activation audio at {size:?}, {point:?}"
                );
                assert!(panel.take_audio().is_empty());
            }
            assert_eq!(panel.spell, Some(331), "{size:?}");
            assert!(panel.selecting_target);
            assert_eq!(panel.selected_scene_actors(&commands), [false; ACTOR_SLOTS]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert_eq!(
                panel.selected_scene_actors(&commands),
                std::array::from_fn(|slot| [5, 8].contains(&slot)),
                "group targets must not collapse to their anchor"
            );
            let ui = context.frame();
            panel.draw(ui, &commands, &names);
            let markers = panel.timeline.markers(
                commands.battle(),
                panel.selected_scene_actors(&commands),
                0.,
            );
            assert_eq!(
                markers
                    .iter()
                    .filter(|marker| marker.tint != u32::MAX)
                    .map(|marker| marker.slot)
                    .collect::<Vec<_>>(),
                [5, 8],
            );
            let draw = context.render();
            let timeline_rect = [[460., 8.], [524., 8.], [524., 72.], [460., 72.]]
                .map(|pos| [canvas[0] + pos[0] * scale, canvas[1] + pos[1] * scale]);
            assert_eq!(
                draw.draw_lists()
                    .map(|list| list
                        .vtx_buffer()
                        .windows(4)
                        .filter(|vertices| {
                            vertices.iter().map(|vertex| vertex.pos).eq(timeline_rect)
                                && vertices
                                    .iter()
                                    .all(|vertex| vertex.col == [255, 126, 126, 255])
                        })
                        .count())
                    .sum::<usize>(),
                2,
                "both group initiative markers must pulse at {size:?}"
            );
            panel.target = Some(5);
            for change in ["disabled", "removed", "invulnerable", "empty"] {
                let actors = std::array::from_fn(|slot| {
                    commands.battle().actor(slot).cloned().map(|mut actor| {
                        if slot == 5 {
                            actor.vitals.enabled = change != "disabled" && change != "empty";
                            actor.vitals.removed = change == "removed";
                            actor.vitals.invulnerable = change == "invulnerable";
                        } else if slot == 8 && change == "empty" {
                            actor.vitals.enabled = false;
                        }
                        actor
                    })
                });
                let changed =
                    BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 0));
                assert_eq!(
                    panel.selected_scene_actors(&changed),
                    std::array::from_fn(|slot| slot == 8 && change != "empty"),
                    "group highlight must recheck eligibility independently of its anchor: {change}"
                );
            }
            assert!(panel.choose_target(&commands, 8));
            assert_eq!(panel.selected_scene_actors(&commands), [false; ACTOR_SLOTS]);
            panel.back();
            assert!(panel.selecting_spell);
            assert_eq!(
                panel.take_audio(),
                [super::super::audio_playback::AudioCue {
                    name: "wa003".into(),
                }]
            );
            assert_eq!(
                panel.selected_scene_actors(&commands),
                std::array::from_fn(|slot| slot == 0)
            );
            assert_eq!(panel.spell_tabs[0], 3);
            context
                .io_mut()
                .add_mouse_pos_event([canvas[0] + 110. * scale, canvas[1] + 373.5 * scale]);
            for (down, activated) in [(false, false), (true, false), (true, true)] {
                context.io_mut().add_key_event(imgui::Key::Enter, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selecting_target, activated);
                assert_eq!(
                    panel.take_audio(),
                    if activated {
                        vec![super::super::audio_playback::AudioCue {
                            name: "wa002".into(),
                        }]
                    } else {
                        vec![]
                    },
                    "hover/back/keyboard activation audio at {size:?}"
                );
                assert!(panel.take_audio().is_empty());
            }
            assert_eq!(panel.spell, Some(301));
            assert_eq!(panel.selected_scene_actors(&commands), [false; ACTOR_SLOTS]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert_eq!(
                panel.selected_scene_actors(&commands),
                std::array::from_fn(|slot| Some(slot) == panel.target)
            );
            assert!(panel.choose_target(&commands, 5));
            assert!(panel.apply_pending(&mut commands).unwrap().is_some());
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(0, 301)
                    .unwrap()
                    .uses,
                0
            );
            drop(context);
            check_spell_scrolling(Some(skin.clone()), size);
        }
    }

    fn check_original_wheel_inert_input(
        skin: Rc<BattleUiSkin>,
        native: &serde_json::Value,
        size: [f32; 2],
    ) {
        let commands = commands(false);
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let names = std::array::from_fn(|slot| format!("actor-{slot}"));
        let key = |scan| match scan {
            0xC8 => imgui::Key::UpArrow,
            0xD0 => imgui::Key::DownArrow,
            0xCB => imgui::Key::LeftArrow,
            0xCD => imgui::Key::RightArrow,
            0x1C => imgui::Key::Enter,
            0x39 => imgui::Key::Space,
            0x0F => imgui::Key::Tab,
            1 => imgui::Key::Escape,
            0x0E => imgui::Key::Backspace,
            0x1E => imgui::Key::A,
            0x20 => imgui::Key::D,
            0x1F => imgui::Key::S,
            0x11 => imgui::Key::W,
            0x21 => imgui::Key::F,
            0x13 => imgui::Key::R,
            _ => panic!("Unexpected native keyboard scan"),
        };
        for case in native["cases"].as_array().unwrap() {
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            assert!(panel.select_source(&commands, 0));
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
            ];
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
                panel.take_audio();
            }
            for frame in case["steps"].as_array().unwrap() {
                let point = frame["mouse"].as_array().unwrap();
                context.io_mut().add_mouse_pos_event([
                    origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                    origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                ]);
                context.io_mut().add_mouse_button_event(
                    imgui::MouseButton::Left,
                    frame["down"].as_bool().unwrap_or(false),
                );
                if let Some(scan) = case["scan"].as_u64() {
                    context
                        .io_mut()
                        .add_key_event(key(scan), frame["key_down"].as_bool().unwrap_or(false));
                }
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selected_source(), Some(0), "{case} {size:?}");
                assert!(!panel.selecting_target && !panel.selecting_spell);
                assert!(panel.pending.is_none());
                assert!(panel.take_audio().is_empty(), "{frame} {size:?}");
                assert_eq!(panel.command_buttons.states, [0; 9]);
                assert!(commands.ready_actors().any(|slot| slot == 0));
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_command_wheel_defers_attacks_keeps_unsupported_buttons_disabled_and_cancels() {
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};
        use radiance_scripting::{
            TextureResolver,
            services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
        };
        use std::cell::RefCell;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = Rc::new(
            BattleUiSkin::load(
                &assets,
                &SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        );
        if let Ok(path) = std::env::var("PAL3_WHEEL_INERT_INPUT_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_wheel_inert_input(skin.clone(), &native, size);
            }
        }
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let mut missing = models.clone();
        missing[5] = "missing".into();
        let mut unconfigured = BattleUi::default();
        assert!(
            unconfigured
                .set_skin(skin.clone(), &commands(false), &missing)
                .is_err()
        );
        assert!(unconfigured.skin.is_none());
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let commands = commands(false);
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            panel.advance_party(&commands, 1., 1.).unwrap();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let names = std::array::from_fn(|slot| format!("actor-{slot}"));
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let origin = [
                (canvas[0] + 10. * scale).floor(),
                (canvas[1] + 225. * scale).floor(),
            ];
            context
                .io_mut()
                .add_mouse_pos_event([canvas[0] + 75. * scale, canvas[1] + 546. * scale]);
            for down in [false, true, false] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                let native = [[43., 505.], [107., 505.], [107., 587.], [43., 587.]];
                let expected =
                    native.map(|pos| [canvas[0] + pos[0] * scale, canvas[1] + pos[1] * scale]);
                assert!(
                    draw.draw_lists()
                        .any(|list| list.vtx_buffer().windows(4).any(|vertices| {
                            vertices.iter().map(|vertex| vertex.pos).eq(expected)
                                && vertices.iter().all(|vertex| vertex.col == [255; 4])
                        }))
                );
                for (rect, uv) in [
                    ([119.5, 519., 204.5, 531.], [0., 0.28125, 0.66015625, 1.]),
                    ([119.5, 521., 195.5, 528.], [0., 0.1875, 0.58984375, 1.]),
                ] {
                    let positions = [
                        [rect[0], rect[1]],
                        [rect[2], rect[1]],
                        [rect[2], rect[3]],
                        [rect[0], rect[3]],
                    ]
                    .map(|pos| [canvas[0] + pos[0] * scale, canvas[1] + pos[1] * scale]);
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    assert!(
                        draw.draw_lists()
                            .any(|list| list.vtx_buffer().windows(4).any(|vertices| {
                                vertices.iter().map(|vertex| vertex.pos).eq(positions)
                                    && vertices.iter().map(|vertex| vertex.uv).eq(uvs)
                            }))
                    );
                }
            }
            assert_eq!(panel.source, Some(0));
            assert!(panel.pending.is_none());
            panel.draw(context.frame(), &commands, &names);
            let draw = context.render();
            let expected = [[0., 0.], [256., 0.], [256., 256.], [0., 256.]]
                .map(|pos| [origin[0] + pos[0] * scale, origin[1] + pos[1] * scale]);
            assert!(
                draw.draw_lists().any(|list| {
                    list.vtx_buffer().windows(4).any(|vertices| {
                        vertices.iter().map(|vertex| vertex.pos).eq(expected)
                            && vertices.iter().all(|vertex| vertex.col == [255; 4])
                    })
                }),
                "authored command-wheel root was relocated at {size:?}"
            );
            panel.target = Some(5);
            for (step, point) in [
                [canvas[0] + 75. * scale, canvas[1] + 510. * scale],
                [origin[0] + 208. * scale, origin[1] + 30. * scale],
                [canvas[0] + 75. * scale, canvas[1] + 510. * scale],
            ]
            .into_iter()
            .enumerate()
            {
                context.io_mut().add_mouse_pos_event(point);
                for down in [false, true, false] {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    panel.draw(context.frame(), &commands, &names);
                    context.render();
                }
                assert_eq!(
                    panel.target, None,
                    "command window blocked the party portrait"
                );
                assert!(
                    panel.is_open(),
                    "blank wheel space must not cancel selection"
                );
                assert!(panel.pending.is_none());
                assert_eq!(
                    panel.take_audio(),
                    if step == 0 {
                        vec![super::super::audio_playback::AudioCue {
                            name: "wa003".into(),
                        }]
                    } else {
                        vec![]
                    },
                    "blank input and reselecting the same source must not replay wheel entry"
                );
            }
            for center in [[134., 176.], [76., 179.]] {
                context.io_mut().add_mouse_pos_event([
                    origin[0] + center[0] * scale,
                    origin[1] + center[1] * scale,
                ]);
                for down in [false, true, false, false, false] {
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    panel.draw_with_actor_idle(
                        context.frame(),
                        &commands,
                        &names,
                        [true; ACTOR_SLOTS],
                        false,
                        Some(std::array::from_fn(|slot| slot == 5)),
                    );
                    let draw = context.render();
                    if down {
                        for uv in [
                            [0., 0.2890625, 0.7109375, 1.],
                            [0., 0.36328125, 0.9921875, 1.],
                        ] {
                            let expected = [
                                [uv[0], uv[1]],
                                [uv[2], uv[1]],
                                [uv[2], uv[3]],
                                [uv[0], uv[3]],
                            ];
                            assert!(draw.draw_lists().any(|list| {
                                list.vtx_buffer().windows(4).any(|vertices| {
                                    vertices.iter().map(|vertex| vertex.uv).eq(expected)
                                })
                            }));
                        }
                    }
                }
                assert!(panel.pending.is_none());
                assert_eq!(panel.selecting_target, center[0] == 76.);
                let audio = panel.take_audio();
                if center[0] == 76. {
                    assert_eq!(
                        audio,
                        [super::super::audio_playback::AudioCue {
                            name: "wa001".into()
                        }]
                    );
                } else {
                    assert_eq!(
                        audio,
                        [super::super::audio_playback::AudioCue {
                            name: "wa004".into()
                        }]
                    );
                }
                assert!(panel.take_audio().is_empty(), "wheel-click audio replayed");
                assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
            }
            assert_eq!(panel.target, Some(5));
            context.io_mut().add_mouse_pos_event([1., 200.]);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                let draw = context.render();
                assert_eq!(panel.target, Some(5));
                let positions = [[460., 8.], [524., 8.], [524., 72.], [460., 72.]]
                    .map(|pos| [canvas[0] + pos[0] * scale, canvas[1] + pos[1] * scale]);
                assert!(draw.draw_lists().any(|list| {
                    list.vtx_buffer().windows(4).any(|vertices| {
                        vertices.iter().map(|vertex| vertex.pos).eq(positions)
                            && vertices
                                .iter()
                                .all(|vertex| vertex.col == [255, 90, 90, 255])
                    })
                }));
            }
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Right, true);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                false,
                Some([false; ACTOR_SLOTS]),
            );
            context.render();
            assert!(panel.is_open());
            assert!(panel.selecting_target);
            assert!(panel.pending.is_none());
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Right, false);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                false,
                Some([false; ACTOR_SLOTS]),
            );
            context.render();
            assert!(panel.selecting_target);
            assert!(panel.pending.is_none());
            assert_eq!(panel.selected_scene_labels(&commands), [false; ACTOR_SLOTS]);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                false,
                Some([false; ACTOR_SLOTS]),
            );
            context.render();
            assert!(!panel.selecting_target);
            assert_eq!(panel.target, None);
            assert!(panel.begin_attack(&commands));
            context.io_mut().add_key_event(imgui::Key::Escape, true);
            panel.draw_with_actor_idle(
                context.frame(),
                &commands,
                &names,
                [true; ACTOR_SLOTS],
                false,
                Some([false; ACTOR_SLOTS]),
            );
            context.render();
            assert!(panel.is_open());
            assert!(panel.selecting_target);
            for _ in 0..3 {
                context.io_mut().delta_time = 0.3;
                panel.draw_with_actor_idle(
                    context.frame(),
                    &commands,
                    &names,
                    [true; ACTOR_SLOTS],
                    false,
                    Some([false; ACTOR_SLOTS]),
                );
                context.render();
                assert!(!panel.selecting_target);
                assert!(
                    panel.is_open(),
                    "held Escape must not cancel the next stage"
                );
            }
            context.io_mut().add_key_event(imgui::Key::Escape, false);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Right, true);
            for _ in 0..2 {
                panel.draw(context.frame(), &commands, &names);
                context.render();
                assert_eq!(panel.selected_source(), Some(0));
            }
            panel.cancel();
            assert!(!panel.is_open());
            assert!(commands.ready_actors().any(|slot| slot == 0));
        }
    }
}
