use std::rc::Rc;

use crate::openpal3::loaders::stats::StatsData;
use imgui::{Condition, ProgressBar, Ui};

use super::{
    battle::{AttackError, PlayerAiStrategy},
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
    Flee {
        source: usize,
    },
    SetAi {
        source: usize,
        strategy: PlayerAiStrategy,
    },
    SetLineup {
        role: usize,
        formation: i32,
    },
    SetProtect {
        source: usize,
        target: Option<usize>,
    },
    Spell {
        source: usize,
        spell: u32,
        targets: SpellTargets,
    },
    Item {
        source: usize,
        item: u32,
        targets: SpellTargets,
    },
    Skill {
        source: usize,
        skill: u32,
        targets: SpellTargets,
    },
    MagicSword {
        source: usize,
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

#[derive(Debug, Clone, PartialEq)]
pub(super) struct BattleSpeechBubble {
    pub(super) text: String,
    pub(super) anchor_ndc: [f32; 2],
    pub(super) jitter_x: i32,
    pub(super) start_time: f32,
    pub(super) duration: f32,
}

impl BattleSpeechBubble {
    /// Native 0x4fe3a5..0x4fe3da and 0x4fe4fd..0x4fe50d: linear alpha fade over `duration`,
    /// hidden once `now - start_time > duration`.
    pub(super) fn alpha(&self, now: f32) -> Option<u8> {
        if !self.duration.is_finite() || self.duration <= 0. || !now.is_finite() {
            return None;
        }
        let elapsed = now - self.start_time;
        if elapsed > self.duration {
            return None;
        }
        let t = (elapsed / self.duration).clamp(0., 1.);
        Some((((1. - t) * 255.) as i32).clamp(0, 255) as u8)
    }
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
    item: Option<u32>,
    skill: Option<u32>,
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
    flee_supported: bool,
    selecting_ai: bool,
    ai_toggles: [bool; 6],
    ai_snapshot: [bool; 6],
    ai_ok_pressed: bool,
    selecting_lineup: bool,
    lineup_drag_role: Option<usize>,
    lineup_drag_offset: [f32; 2],
    lineup_selected_role: Option<usize>,
    selecting_protect: bool,
    protect_choice: Option<usize>,
    protect_snapshot: Option<usize>,
    protect_ok_pressed: bool,
    selecting_skill: bool,
    skill_hover: Option<usize>,
    skill_description: String,
    inventory: Option<crate::openpal3::states::inventory::InventoryState>,
    selecting_item: bool,
    item_tab: usize,
    item_scroll: [usize; 3],
    item_hover: [Option<usize>; 3],
    item_description: String,
    command_source: Option<usize>,
    target_frame: NativeTargetFrame,
    target_invalidated: bool,
    source_cancel_frames: Option<u8>,
    source_cancel_return_sound: bool,
    command_consumed: bool,
    spell_names: super::spell_name::SpellNameBanners,
    speech_bubble: Option<BattleSpeechBubble>,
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

    #[allow(dead_code)]
    pub(super) fn show_speech_bubble(
        &mut self,
        text: impl Into<String>,
        anchor_ndc: [f32; 2],
        jitter_x: i32,
        duration: f32,
    ) {
        self.speech_bubble = Some(BattleSpeechBubble {
            text: text.into(),
            anchor_ndc,
            jitter_x: jitter_x.clamp(0, 31),
            start_time: self.now,
            duration,
        });
    }

    pub(super) fn clear_speech_bubble(&mut self) {
        self.speech_bubble = None;
    }

    #[cfg(test)]
    pub(super) fn speech_bubble(&self) -> Option<&BattleSpeechBubble> {
        self.speech_bubble.as_ref()
    }

    pub(super) fn draw_speech_bubble(&mut self, ui: &imgui::Ui) {
        let Some(bubble) = self.speech_bubble.as_ref() else {
            return;
        };
        let Some(alpha) = bubble.alpha(self.now) else {
            self.speech_bubble = None;
            return;
        };
        if !bubble.anchor_ndc[0].is_finite() || !bubble.anchor_ndc[1].is_finite() {
            return;
        }
        let [width, height] = ui.io().display_size;
        if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
            return;
        }
        let anchor_screen = [
            ((f64::from(bubble.anchor_ndc[0]) + 1.) * f64::from(width) * 0.5) as f32,
            ((1. - f64::from(bubble.anchor_ndc[1])) * f64::from(height) * 0.5) as f32,
        ];
        if let Some(skin) = &self.skin {
            skin.dialog_bubble(ui, anchor_screen, bubble.jitter_x, &bubble.text, alpha);
        }
    }

    pub(super) fn draw_feedbacks(
        &self,
        ui: &imgui::Ui,
        draws: &[super::resource_feedback::FloatingFeedback],
    ) {
        if draws.is_empty() {
            return;
        }
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. || !width.is_finite() || !height.is_finite() {
            return;
        }
        let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            .map(|font| ui.push_font(font));
        let font_size = (24. * scale).max(1.);
        for draw in draws {
            if !draw.position[0].is_finite() || !draw.position[1].is_finite() {
                continue;
            }
            let alpha = (draw.color >> 24) & 0xff;
            if alpha == 0 {
                continue;
            }
            // Native gbColorQuad is 0xAARRGGBB; ImGui ImU32 is 0xAABBGGRR.
            let r = (draw.color >> 16) & 0xff;
            let g = (draw.color >> 8) & 0xff;
            let b = draw.color & 0xff;
            let color = (alpha << 24) | (b << 16) | (g << 8) | r;
            let x = (f64::from(draw.position[0]) + 1.) * f64::from(width) * 0.5;
            let y = (1. - f64::from(draw.position[1])) * f64::from(height) * 0.5;
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            unsafe {
                imgui::sys::ImDrawList_AddText_FontPtr(
                    imgui::sys::igGetBackgroundDrawList_Nil(),
                    imgui::sys::igGetFont(),
                    font_size,
                    imgui::sys::ImVec2 {
                        x: x as f32,
                        y: y as f32,
                    },
                    color,
                    draw.text.as_ptr().cast(),
                    draw.text.as_ptr().add(draw.text.len()).cast(),
                    0.,
                    std::ptr::null(),
                );
            }
        }
    }

    pub(super) fn set_flee_supported(&mut self, supported: bool) {
        self.flee_supported = supported;
    }

    pub(super) fn apply_banner_text(
        &mut self,
        source: usize,
        text: &str,
        step: super::spell_name::SpellNameStep,
    ) {
        self.spell_names.apply_text(source, text, step);
    }

    #[cfg(test)]
    pub(super) fn visible_banner_captions(&self) -> [Option<super::spell_name::BannerCaption>; 2] {
        self.spell_names.visible_captions()
    }

    pub(super) fn draw_spell_names(&self, ui: &imgui::Ui, data: Option<&StatsData>) {
        let captions = self.spell_names.visible_captions();
        if let Some(skin) = &self.skin {
            skin.spell_name_captions(ui, &captions);
            return;
        }
        if captions.iter().all(Option::is_none) {
            return;
        }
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
                for caption in captions.iter().flatten() {
                    match caption {
                        super::spell_name::BannerCaption::Spell(spell) => {
                            if let Some(definition) = data.and_then(|d| d.magic(*spell)) {
                                ui.text(&definition.name);
                            }
                        }
                        super::spell_name::BannerCaption::Text(text) if !text.is_empty() => {
                            ui.text(text);
                        }
                        _ => {}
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

    pub(super) fn skin(&self) -> Option<&Rc<super::ui_skin::BattleUiSkin>> {
        self.skin.as_ref()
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
            && (self.selecting_spell
                || self.selecting_item
                || (self.selecting_target
                    && self.spell.is_none()
                    && self.item.is_none()
                    && self.skill.is_none()));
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
                && !commands.battle().actor(slot).unwrap().ai.enabled
                && commands
                    .battle()
                    .actor(slot)
                    .unwrap()
                    .can_manually_control()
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
            BattleUiCommand::Attack { source, .. }
            | BattleUiCommand::Spell { source, .. }
            | BattleUiCommand::Item { source, .. }
            | BattleUiCommand::Skill { source, .. } => source,
            BattleUiCommand::Defend { .. }
            | BattleUiCommand::Flee { .. }
            | BattleUiCommand::MagicSword { .. }
            | BattleUiCommand::SetAi { .. }
            | BattleUiCommand::SetLineup { .. }
            | BattleUiCommand::SetProtect { .. } => return,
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
        } else if matches!(command, BattleUiCommand::Item { .. }) {
            if !self.open_item(commands) {
                self.cancel();
            }
        } else if matches!(command, BattleUiCommand::Skill { .. }) {
            if !self.open_skill(commands) {
                self.cancel();
            }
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
                let can_revive = definition.kind == 1 && definition.conditions[24] == 2;
                return match self.target.and_then(|anchor| {
                    spell_selection::targets_with_revive(
                        commands.battle(),
                        definition.target_mode,
                        anchor,
                        can_revive,
                    )
                }) {
                    Some(SpellTargets::Single(target)) => {
                        std::array::from_fn(|slot| slot == target)
                    }
                    Some(SpellTargets::Group(mask)) => mask,
                    None => empty,
                };
            }
            if let Some(item) = self.item {
                let Some(definition) = self.spell_data.as_ref().and_then(|data| data.item(item))
                else {
                    return empty;
                };
                let can_revive = definition.category == 1 && definition.conditions[24] == 2;
                return match self.target.and_then(|anchor| {
                    spell_selection::targets_with_revive(
                        commands.battle(),
                        definition.use_scope,
                        anchor,
                        can_revive,
                    )
                }) {
                    Some(SpellTargets::Single(target)) => {
                        std::array::from_fn(|slot| slot == target)
                    }
                    Some(SpellTargets::Group(mask)) => mask,
                    None => empty,
                };
            }
            if let Some(skill) = self.skill {
                let Some(definition) = self.spell_data.as_ref().and_then(|data| data.magic(skill))
                else {
                    return empty;
                };
                let can_revive =
                    matches!(definition.target_mode, 1 | 2) && definition.conditions[24] == 2;
                return match self.target.and_then(|anchor| {
                    spell_selection::targets_with_revive(
                        commands.battle(),
                        definition.target_mode,
                        anchor,
                        can_revive,
                    )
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
            if let Some(
                BattleUiCommand::Defend { source }
                | BattleUiCommand::Flee { source }
                | BattleUiCommand::MagicSword { source },
            ) = self.pending
            {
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
                    Some(
                        BattleUiCommand::Defend { source }
                        | BattleUiCommand::Flee { source }
                        | BattleUiCommand::MagicSword { source }
                        | BattleUiCommand::SetAi { source, .. }
                        | BattleUiCommand::SetProtect { source, .. },
                    ) => slot == source,
                    Some(BattleUiCommand::SetLineup { role, .. }) => slot == role,
                    Some(
                        BattleUiCommand::Spell {
                            source, targets, ..
                        }
                        | BattleUiCommand::Item {
                            source, targets, ..
                        }
                        | BattleUiCommand::Skill {
                            source, targets, ..
                        },
                    ) => {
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
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.spell = None;
        self.item = None;
        self.skill = None;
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
            self.selecting_item = self.item.take().is_some();
            self.selecting_skill = self.skill.take().is_some();
            self.spell_description.clear();
            self.spell_scroll = Default::default();
            self.spell_first = Default::default();
            self.spell_hover = Default::default();
            self.item_hover = [None; 3];
            self.item_description.clear();
            self.skill_hover = None;
            self.skill_description.clear();
            if (self.selecting_spell || self.selecting_item || self.selecting_skill)
                && self.skin.is_some()
            {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa003".into(),
                });
            }
        } else if self.selecting_spell {
            self.selecting_spell = false;
        } else if self.selecting_ai {
            self.selecting_ai = false;
            self.ai_ok_pressed = false;
        } else if self.selecting_lineup {
            self.selecting_lineup = false;
            self.lineup_drag_role = None;
            self.lineup_selected_role = None;
        } else if self.selecting_protect {
            self.selecting_protect = false;
            self.protect_ok_pressed = false;
        } else if self.selecting_skill {
            self.selecting_skill = false;
            self.skill_hover = None;
            self.skill_description.clear();
        } else if self.selecting_item {
            self.selecting_item = false;
            self.item_hover = [None; 3];
            self.item_description.clear();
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
        if self.source != Some(source)
            || self.selecting_target
            || self.selecting_spell
            || self.selecting_ai
            || self.selecting_lineup
            || self.selecting_protect
            || self.selecting_skill
            || self.selecting_item
        {
            self.command_source = None;
        }
        self.source = Some(source);
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.target = None;
        self.selecting_spell = false;
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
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
        if let Some(spell) = self.spell {
            let Some(def) = self.spell_data.as_ref().and_then(|data| data.magic(spell)) else {
                return Vec::new();
            };
            let can_revive = def.kind == 1 && def.conditions[24] == 2;
            spell_selection::eligible_for_mode_with_revive(
                commands.battle(),
                def.target_mode,
                can_revive,
            )
            .into_iter()
            .enumerate()
            .filter_map(|(slot, eligible)| eligible.then_some(slot))
            .collect()
        } else if let Some(item) = self.item {
            let Some(def) = self.spell_data.as_ref().and_then(|data| data.item(item)) else {
                return Vec::new();
            };
            let can_revive = def.category == 1 && def.conditions[24] == 2;
            spell_selection::eligible_for_mode_with_revive(
                commands.battle(),
                def.use_scope,
                can_revive,
            )
            .into_iter()
            .enumerate()
            .filter_map(|(slot, eligible)| eligible.then_some(slot))
            .collect()
        } else if let Some(skill) = self.skill {
            let Some(def) = self.spell_data.as_ref().and_then(|data| data.magic(skill)) else {
                return Vec::new();
            };
            let can_revive = matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2;
            spell_selection::eligible_for_mode_with_revive(
                commands.battle(),
                def.target_mode,
                can_revive,
            )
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
            let def = self.spell_data.as_ref()?.magic(spell)?;
            if matches!(def.target_mode, 1 | 2) {
                let single = def.target_mode == 1;
                let can_revive = def.kind == 1 && def.conditions[24] == 2;
                let cures_poison = std::array::from_fn(|index| def.conditions[index] == 2);
                super::target_selection::ally_default_with_revive(
                    commands.battle(),
                    if single {
                        spell_selection::eligible_for_mode_with_revive(
                            commands.battle(),
                            def.target_mode,
                            can_revive,
                        )
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    cures_poison,
                    can_revive,
                )
            } else {
                let single = def.target_mode == 3;
                super::target_selection::opponent_default(
                    commands.battle(),
                    if single {
                        spell_selection::eligible(commands.battle())
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    single,
                )
            }
        } else if let Some(item) = self.item {
            let def = self.spell_data.as_ref()?.item(item)?;
            if matches!(def.use_scope, 1 | 2) {
                let single = def.use_scope == 1;
                let can_revive = def.category == 1 && def.conditions[24] == 2;
                let cures_poison = std::array::from_fn(|index| def.conditions[index] == 2);
                let prefer_mp = def.amounts[2] > 0 && def.amounts[0] <= 0 && def.amounts[1] <= 0;
                super::target_selection::item_ally_default_with_revive(
                    commands.battle(),
                    if single {
                        spell_selection::eligible_for_mode_with_revive(
                            commands.battle(),
                            def.use_scope,
                            can_revive,
                        )
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    cures_poison,
                    prefer_mp,
                    can_revive,
                )
            } else {
                let single = def.use_scope == 3;
                super::target_selection::opponent_default(
                    commands.battle(),
                    if single {
                        spell_selection::eligible(commands.battle())
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    single,
                )
            }
        } else if let Some(skill) = self.skill {
            let def = self.spell_data.as_ref()?.magic(skill)?;
            if matches!(def.target_mode, 1 | 2) {
                let single = def.target_mode == 1;
                let can_revive = def.conditions[24] == 2;
                let cures_poison = std::array::from_fn(|index| def.conditions[index] == 2);
                super::target_selection::ally_default_with_revive(
                    commands.battle(),
                    if single {
                        spell_selection::eligible_for_mode_with_revive(
                            commands.battle(),
                            def.target_mode,
                            can_revive,
                        )
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    cures_poison,
                    can_revive,
                )
            } else {
                let single = def.target_mode == 3;
                super::target_selection::opponent_default(
                    commands.battle(),
                    if single {
                        spell_selection::eligible(commands.battle())
                    } else {
                        [true; ACTOR_SLOTS]
                    },
                    single,
                )
            }
        } else {
            Self::default_target(commands, self.source?)
        }
    }

    fn selection_available(&self, commands: &BattleCommands) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        if let Some(spell) = self.spell {
            let def = self.spell_data.as_ref().unwrap().magic(spell).unwrap();
            spell_selection::targets_with_revive(
                commands.battle(),
                def.target_mode,
                target,
                def.kind == 1 && def.conditions[24] == 2,
            )
            .is_some()
        } else if let Some(item) = self.item {
            let def = self.spell_data.as_ref().unwrap().item(item).unwrap();
            spell_selection::targets_with_revive(
                commands.battle(),
                def.use_scope,
                target,
                def.category == 1 && def.conditions[24] == 2,
            )
            .is_some()
        } else if let Some(skill) = self.skill {
            let def = self.spell_data.as_ref().unwrap().magic(skill).unwrap();
            spell_selection::targets_with_revive(
                commands.battle(),
                def.target_mode,
                target,
                matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2,
            )
            .is_some()
        } else {
            self.source.is_some_and(|source| {
                Self::validate_attack_selection(commands, source, target).is_ok()
            })
        }
    }

    pub fn open_spells(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.pending.is_some()
            || self.spell_data.is_none()
            || commands.battle().party_magic().is_none()
            || commands
                .battle()
                .actor(source)
                .and_then(|actor| actor.native_condition(15))
                .unwrap_or(false)
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_spell = true;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.selecting_target = false;
        self.spell = None;
        self.item = None;
        self.skill = None;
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
        let can_revive = definition.kind == 1 && definition.conditions[24] == 2;
        let anchor = spell_selection::eligible_for_mode_with_revive(
            commands.battle(),
            definition.target_mode,
            can_revive,
        )
        .into_iter()
        .position(|eligible| eligible)
        .ok_or(CommandError::Spell(SpellError::InvalidTarget))?;
        let targets = spell_selection::targets_with_revive(
            commands.battle(),
            definition.target_mode,
            anchor,
            can_revive,
        )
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
        self.item = None;
        self.selecting_spell = false;
        self.selecting_target = true;
        self.target = self.selection_default(commands);
        true
    }

    pub(super) fn inventory_ref(
        &self,
    ) -> Option<&crate::openpal3::states::inventory::InventoryState> {
        self.inventory.as_ref()
    }

    pub(super) fn inventory_mut(
        &mut self,
    ) -> Option<&mut crate::openpal3::states::inventory::InventoryState> {
        self.inventory.as_mut()
    }

    pub(super) fn spell_data_ref(&self) -> Option<&Rc<StatsData>> {
        self.spell_data.as_ref()
    }

    fn item_availability(&self, commands: &BattleCommands, item: u32) -> Result<(), CommandError> {
        let source = self.source.ok_or(CommandError::NotReady)?;
        let data = self
            .spell_data
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        let definition = data
            .item(item)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let can_revive = definition.category == 1 && definition.conditions[24] == 2;
        let anchor = spell_selection::eligible_for_mode_with_revive(
            commands.battle(),
            definition.use_scope,
            can_revive,
        )
        .into_iter()
        .position(|eligible| eligible)
        .ok_or(CommandError::Spell(SpellError::InvalidTarget))?;
        let targets = spell_selection::targets_with_revive(
            commands.battle(),
            definition.use_scope,
            anchor,
            can_revive,
        )
        .ok_or(CommandError::Spell(SpellError::UnsupportedKind))?;
        commands
            .battle()
            .validate_player_item(source, item, targets, inventory, data)
            .map(|_| ())
            .map_err(CommandError::Spell)
    }

    pub fn begin_item(&mut self, commands: &BattleCommands, item: u32) -> bool {
        if !self.selecting_item
            || self.pending.is_some()
            || self.item_availability(commands, item).is_err()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.target_invalidated = false;
        self.spell = None;
        self.skill = None;
        self.item = Some(item);
        self.selecting_item = false;
        self.selecting_target = true;
        self.target = self.selection_default(commands);
        true
    }

    fn skill_availability(
        &self,
        commands: &BattleCommands,
        skill: u32,
    ) -> Result<(), CommandError> {
        let source = self.source.ok_or(CommandError::NotReady)?;
        let data = self
            .spell_data
            .as_ref()
            .ok_or(CommandError::UnsupportedPresentation)?;
        let definition = data
            .magic(skill)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let can_revive = matches!(definition.target_mode, 1 | 2) && definition.conditions[24] == 2;
        let anchor = spell_selection::eligible_for_mode_with_revive(
            commands.battle(),
            definition.target_mode,
            can_revive,
        )
        .into_iter()
        .position(|eligible| eligible)
        .ok_or(CommandError::Spell(SpellError::InvalidTarget))?;
        let targets = spell_selection::targets_with_revive(
            commands.battle(),
            definition.target_mode,
            anchor,
            can_revive,
        )
        .ok_or(CommandError::Spell(SpellError::UnsupportedKind))?;
        commands
            .battle()
            .validate_player_skill(source, skill, targets, self.inventory.as_ref(), data)
            .map(|_| ())
            .map_err(CommandError::Spell)
    }

    pub fn begin_skill(&mut self, commands: &BattleCommands, skill: u32) -> bool {
        if !self.selecting_skill
            || self.pending.is_some()
            || self.skill_availability(commands, skill).is_err()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.target_invalidated = false;
        self.spell = None;
        self.item = None;
        self.skill = Some(skill);
        self.selecting_skill = false;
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
        let def = data
            .magic(spell)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let mask = spell_selection::eligible_for_mode_with_revive(
            commands.battle(),
            def.target_mode,
            def.kind == 1 && def.conditions[24] == 2,
        );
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
        let def = data
            .magic(spell)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let mask = spell_selection::eligible_for_mode_with_revive(
            commands.battle(),
            def.target_mode,
            def.kind == 1 && def.conditions[24] == 2,
        );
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
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.spell = None;
        self.item = None;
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
            let def = data.magic(spell).unwrap();
            let Some(targets) = spell_selection::targets_with_revive(
                commands.battle(),
                def.target_mode,
                target,
                def.kind == 1 && def.conditions[24] == 2,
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
        } else if let Some(item) = self.item {
            let Some(data) = self.spell_data.as_ref() else {
                return false;
            };
            let Some(inventory) = self.inventory.as_ref() else {
                return false;
            };
            let Some(def) = data.item(item) else {
                return false;
            };
            let Some(targets) = spell_selection::targets_with_revive(
                commands.battle(),
                def.use_scope,
                target,
                def.category == 1 && def.conditions[24] == 2,
            ) else {
                return false;
            };
            if commands
                .battle()
                .validate_player_item(source, item, targets, inventory, data)
                .is_err()
            {
                return false;
            }
            self.pending = Some(BattleUiCommand::Item {
                source,
                item,
                targets,
            });
        } else if let Some(skill) = self.skill {
            let Some(data) = self.spell_data.as_ref() else {
                return false;
            };
            let Some(def) = data.magic(skill) else {
                return false;
            };
            let Some(targets) = spell_selection::targets_with_revive(
                commands.battle(),
                def.target_mode,
                target,
                matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2,
            ) else {
                return false;
            };
            if commands
                .battle()
                .validate_player_skill(source, skill, targets, self.inventory.as_ref(), data)
                .is_err()
            {
                return false;
            }
            self.pending = Some(BattleUiCommand::Skill {
                source,
                skill,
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

    pub fn choose_flee(&mut self) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some() || self.pending.is_some() {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.pending = Some(BattleUiCommand::Flee { source });
        true
    }

    /// Native 0x4dc997 (`0x10d`): clicking the Magic Sword release button hides the wheel and
    /// immediately completes player command selection without target picking.
    pub fn choose_magic_sword(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if !Self::magic_sword_button_visible(commands, source)
            || self.source_cancel_frames.is_some()
            || self.pending.is_some()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.pending = Some(BattleUiCommand::MagicSword { source });
        true
    }

    pub fn selecting_ai(&self) -> bool {
        self.selecting_ai
    }

    pub fn ai_toggles(&self) -> [bool; 6] {
        self.ai_toggles
    }

    /// Native 0x4dcb2a -> 0x4f9790 + 0x518af0: open `CBAIWindow` with actor's AI flags.
    pub fn open_ai(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source.filter(|&slot| slot < 5) else {
            return false;
        };
        if self.source_cancel_frames.is_some() || self.pending.is_some() {
            return false;
        }
        let Some(actor) = commands.battle().actor(source) else {
            return false;
        };
        let ai = actor.ai;
        let toggles = [
            ai.attack,
            ai.item,
            ai.skill,
            ai.magic,
            !ai.negative,
            ai.enabled,
        ];
        self.ai_toggles = toggles;
        self.ai_snapshot = toggles;
        self.ai_ok_pressed = false;
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.selecting_spell = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.selecting_ai = true;
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        true
    }

    /// Native 0x4dd7d3..0x4dda27 toggle coupling and `wa001`/`wa004` audio cues.
    pub fn toggle_ai_option(&mut self, index: usize) {
        if !self.selecting_ai || index >= 6 {
            return;
        }
        match index {
            5 => {
                // `0xdb` master AI toggle: ON forces attack ON; OFF clears attack/item/skill/magic.
                self.ai_toggles[5] = !self.ai_toggles[5];
                if self.ai_toggles[5] {
                    self.ai_toggles[0] = true;
                } else {
                    self.ai_toggles[0] = false;
                    self.ai_toggles[1] = false;
                    self.ai_toggles[2] = false;
                    self.ai_toggles[3] = false;
                }
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa001".into(),
                });
            }
            0 => {
                // `0xd6` attack: requires master AI ON; turning attack OFF clears item/skill/magic/ai.
                if !self.ai_toggles[5] {
                    self.ai_toggles[0] = false;
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                } else {
                    self.ai_toggles[0] = !self.ai_toggles[0];
                    if !self.ai_toggles[0] {
                        self.ai_toggles[1] = false;
                        self.ai_toggles[2] = false;
                        self.ai_toggles[3] = false;
                        self.ai_toggles[5] = false;
                    }
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa001".into(),
                    });
                }
            }
            1..=3 => {
                // `0xd7..=0xd9` item/skill/magic: requires master AI ON.
                if !self.ai_toggles[5] {
                    self.ai_toggles[index] = false;
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                } else {
                    self.ai_toggles[index] = !self.ai_toggles[index];
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa001".into(),
                    });
                }
            }
            4 => {
                // `0xda` affirmative (`!negative`): requires master AI ON; otherwise reverts.
                if !self.ai_toggles[5] {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                } else {
                    self.ai_toggles[4] = !self.ai_toggles[4];
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa001".into(),
                    });
                }
            }
            _ => unreachable!(),
        }
    }

    /// Native 0x4dda28..0x4ddc39 (`0xdc` ok): closes AI window; submits `SetAi` only if changed.
    pub fn confirm_ai(&mut self) -> bool {
        let Some(source) = self.source.filter(|&slot| slot < 5) else {
            return false;
        };
        if !self.selecting_ai || self.pending.is_some() {
            return false;
        }
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.audio.push(super::audio_playback::AudioCue {
            name: "wa001".into(),
        });
        let changed = self.ai_toggles[5] != self.ai_snapshot[5]
            || (self.ai_toggles[5] && self.ai_toggles != self.ai_snapshot);
        if changed {
            self.pending = Some(BattleUiCommand::SetAi {
                source,
                strategy: PlayerAiStrategy {
                    attack: self.ai_toggles[0],
                    magic: self.ai_toggles[3],
                    skill: self.ai_toggles[2],
                    item: self.ai_toggles[1],
                    negative: !self.ai_toggles[4],
                    enabled: self.ai_toggles[5],
                },
            });
            true
        } else {
            false
        }
    }

    /// UI paints before director updates. Revalidate the deferred click on the
    pub fn selecting_lineup(&self) -> bool {
        self.selecting_lineup
    }

    /// Native 0x4dcb6a -> 0x4ddc90: open `CBLineupWindow` if `CanLineup` (`0x4df3d0`).
    pub fn open_lineup(&mut self, commands: &BattleCommands) -> bool {
        if self.source.filter(|&slot| slot < 5).is_none()
            || self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || !commands.can_lineup()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.selecting_spell = false;
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.selecting_lineup = true;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        true
    }

    pub fn request_lineup_swap(
        &mut self,
        commands: &BattleCommands,
        role: usize,
        formation: i32,
    ) -> bool {
        if !self.selecting_lineup
            || self.pending.is_some()
            || role >= 5
            || !(1..=6).contains(&formation)
        {
            return false;
        }
        let Some(actor) = commands.battle().actor(role) else {
            return false;
        };
        if actor.vitals.current.hp <= 0 || actor.formation == formation {
            return false;
        }
        if (0..5).any(|slot| {
            commands
                .battle()
                .actor(slot)
                .is_some_and(|other| other.formation == formation && other.vitals.current.hp <= 0)
        }) {
            return false;
        }
        self.pending = Some(BattleUiCommand::SetLineup { role, formation });
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa001".into(),
            });
        }
        true
    }

    pub fn close_lineup(&mut self) {
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
    }

    pub fn selecting_protect(&self) -> bool {
        self.selecting_protect
    }

    pub fn protect_choice(&self) -> Option<usize> {
        self.protect_choice
    }

    /// Native 0x4dcbb0 -> 0x4de8c0: open `CBProtectWindow` when slot `0` stands in formation `6`.
    pub fn open_protect(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || !commands.can_open_protect(source)
        {
            return false;
        }
        let current = commands.protect_target();
        self.protect_choice = current;
        self.protect_snapshot = current;
        self.protect_ok_pressed = false;
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.selecting_spell = false;
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.selecting_protect = true;
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        true
    }

    /// Native 0x4deda8..0x4dee42: radio-toggle heroine push-button (`None` if already selected).
    pub fn toggle_protect_role(&mut self, commands: &BattleCommands, role: usize) -> bool {
        if !self.selecting_protect
            || !(1..=3).contains(&role)
            || !commands
                .battle()
                .actor(role)
                .is_some_and(|actor| actor.vitals.current.hp > 0)
        {
            return false;
        }
        self.protect_choice = if self.protect_choice == Some(role) {
            None
        } else {
            Some(role)
        };
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa001".into(),
            });
        }
        true
    }

    /// Native 0x4dec60..0x4deda5 (`0x11a` OK): closes Protect window; submits `SetProtect` only if changed.
    pub fn confirm_protect(&mut self) -> bool {
        let Some(source) = self.source.filter(|&slot| slot == 0) else {
            return false;
        };
        if !self.selecting_protect || self.pending.is_some() {
            return false;
        }
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa001".into(),
            });
        }
        if self.protect_choice != self.protect_snapshot {
            self.pending = Some(BattleUiCommand::SetProtect {
                source,
                target: self.protect_choice,
            });
            true
        } else {
            false
        }
    }

    pub fn close_protect(&mut self) {
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
    }

    /// Native 0x4dc25f..0x4dc2bb: `0x10d` (`control/mj`) is visible only for slot 0 (Jingtian)
    /// when `magic_sword` is equipped and `magic_sword_charge.charge > 199.9f` (`0x56fc58`).
    pub(super) fn magic_sword_button_visible(commands: &BattleCommands, source: usize) -> bool {
        source == 0
            && commands.battle().actor(0).is_some_and(|actor| {
                actor.magic_sword
                    && actor.magic_sword_charge.is_some_and(|sword| {
                        sword.charge > super::ui_skin::MAGIC_SWORD_RELEASE_THRESHOLD
                    })
            })
    }

    pub fn selecting_skill(&self) -> bool {
        self.selecting_skill
    }

    pub fn skill_description(&self) -> &str {
        &self.skill_description
    }

    /// Native 0x4dcd40 (`ProcSkillList`): open `CBSkillList` for the active party slot.
    pub fn open_skill(&mut self, commands: &BattleCommands) -> bool {
        if self.source.is_none()
            || self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || self.spell_data.is_none()
            || commands.battle().party_magic().is_none()
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.selecting_spell = false;
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.spell = None;
        self.item = None;
        self.skill = None;
        self.target = None;
        self.selecting_skill = true;
        self.skill_hover = None;
        self.skill_description.clear();
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        true
    }

    pub fn close_skill(&mut self) {
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
    }

    pub(crate) fn set_inventory(
        &mut self,
        inventory: crate::openpal3::states::inventory::InventoryState,
    ) {
        self.inventory = Some(inventory);
    }

    pub fn selecting_item(&self) -> bool {
        self.selecting_item
    }

    pub fn item_tab(&self) -> usize {
        self.item_tab
    }

    pub fn item_description(&self) -> &str {
        &self.item_description
    }

    /// Native 0x4dd340 (`ProcItemList`): open `CBItemList` for the active party slot.
    pub fn open_item(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || self.spell_data.is_none()
            || self.inventory.is_none()
            || commands
                .battle()
                .actor(source)
                .and_then(|actor| actor.native_condition(16))
                .unwrap_or(false)
        {
            return false;
        }
        self.target_frame = NativeTargetFrame::Detached;
        self.selecting_target = false;
        self.selecting_spell = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.spell = None;
        self.item = None;
        self.skill = None;
        self.target = None;
        self.selecting_item = true;
        self.item_hover = [None; 3];
        self.item_description.clear();
        if self.skin.is_some() {
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        true
    }

    pub fn close_item(&mut self) {
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
    }

    /// game thread; neither drawing nor selecting a target applies an effect.
    pub fn apply_pending(
        &mut self,
        commands: &mut BattleCommands,
    ) -> Result<Option<ActionId>, CommandError> {
        let Some(command) = self.take_pending() else {
            return Ok(None);
        };
        if let BattleUiCommand::SetLineup { role, formation } = command {
            commands.swap_party_formation(role, formation);
            return Ok(None);
        }
        let source = match command {
            BattleUiCommand::Attack { source, .. }
            | BattleUiCommand::Defend { source }
            | BattleUiCommand::Flee { source }
            | BattleUiCommand::MagicSword { source }
            | BattleUiCommand::SetAi { source, .. }
            | BattleUiCommand::SetProtect { source, .. }
            | BattleUiCommand::Spell { source, .. }
            | BattleUiCommand::Item { source, .. }
            | BattleUiCommand::Skill { source, .. } => source,
            BattleUiCommand::SetLineup { .. } => unreachable!(),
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
            BattleUiCommand::Flee { source } => commands.queue_flee(source),
            BattleUiCommand::SetAi { source, strategy } => {
                commands.set_actor_ai(source, strategy);
                return Ok(None);
            }
            BattleUiCommand::SetProtect { target, .. } => {
                commands.set_protect_target(target);
                return Ok(None);
            }
            BattleUiCommand::SetLineup { .. } => unreachable!(),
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
            BattleUiCommand::Item {
                source,
                item,
                targets,
            } => {
                let data = self
                    .spell_data
                    .as_ref()
                    .ok_or(CommandError::UnsupportedPresentation)?;
                let inventory = self
                    .inventory
                    .as_ref()
                    .ok_or(CommandError::UnsupportedPresentation)?;
                commands.queue_player_item(source, item, targets, inventory, data)
            }
            BattleUiCommand::Skill {
                source,
                skill,
                targets,
            } => {
                let data = self
                    .spell_data
                    .as_ref()
                    .ok_or(CommandError::UnsupportedPresentation)?;
                commands.queue_player_skill(source, skill, targets, self.inventory.as_ref(), data)
            }
            BattleUiCommand::MagicSword { source } => {
                let data = self
                    .spell_data
                    .as_ref()
                    .ok_or(CommandError::UnsupportedPresentation)?;
                commands.queue_magic_sword(source, data)
            }
        }
        .map(Some)
    }

    pub(super) fn take_pending(&mut self) -> Option<BattleUiCommand> {
        let command = self.pending.take()?;
        if matches!(command, BattleUiCommand::SetLineup { .. }) {
            // Native 0x4de64c keeps CBLineupWindow open after a formation swap until right-click.
            return Some(command);
        }
        // The native consumer does not rescan ready sources in its consumption pass.
        self.command_consumed = true;
        self.target_frame = NativeTargetFrame::Detached;
        self.source = None;
        self.selecting_target = false;
        self.target = None;
        self.selecting_spell = false;
        self.selecting_ai = false;
        self.ai_ok_pressed = false;
        self.selecting_lineup = false;
        self.lineup_drag_role = None;
        self.lineup_selected_role = None;
        self.selecting_protect = false;
        self.protect_ok_pressed = false;
        self.selecting_skill = false;
        self.skill_hover = None;
        self.skill_description.clear();
        self.selecting_item = false;
        self.item_hover = [None; 3];
        self.item_description.clear();
        self.spell = None;
        self.item = None;
        self.skill = None;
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
                    BattleUiCommand::Spell { spell, targets: SpellTargets::Group(selected), .. }
                        if !selected.into_iter()
                            .zip(spell_selection::eligible_for_mode_with_revive(
                                commands.battle(),
                                self.spell_data
                                    .as_ref()
                                    .and_then(|data| data.magic(spell))
                                    .map_or(0, |def| def.target_mode),
                                self.spell_data
                                    .as_ref()
                                    .and_then(|data| data.magic(spell))
                                    .is_some_and(|def| def.kind == 1 && def.conditions[24] == 2),
                            ))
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
        if self.selecting_ai {
            if let Some(skin) = self.skin.clone() {
                if cancel_key || right_mouse.first_clicked {
                    self.selecting_ai = false;
                    self.ai_ok_pressed = false;
                    return;
                }
                if let Some(source) = self.source.filter(|&slot| slot < 5) {
                    self.draw_native_ai_window(ui, &skin, source, scale, spell_mouse);
                }
                return;
            }
        }
        if self.selecting_lineup {
            if let Some(skin) = self.skin.clone() {
                if cancel_key || right_mouse.first_clicked {
                    self.close_lineup();
                    return;
                }
                self.draw_native_lineup_window(ui, &skin, commands, scale, spell_mouse);
                return;
            }
        }
        if self.selecting_protect {
            if let Some(skin) = self.skin.clone() {
                if cancel_key || right_mouse.first_clicked {
                    self.close_protect();
                    return;
                }
                self.draw_native_protect_window(ui, &skin, commands, scale, spell_mouse);
                return;
            }
        }
        if self.selecting_skill {
            if self.skin.is_some() {
                self.draw_skill_menu(
                    ui,
                    commands,
                    spell_keys,
                    Some(spell_mouse),
                    cancel_key || right_mouse.first_clicked,
                );
                return;
            }
        }
        if self.selecting_item {
            if self.skin.is_some() {
                self.draw_item_menu(
                    ui,
                    commands,
                    spell_keys,
                    Some(spell_mouse),
                    cancel_key || right_mouse.first_clicked,
                );
                return;
            }
        }
        if let Some(skin) = self.skin.clone() {
            if self.source.is_none() {
                return;
            }
            if matches!(
                self.pending,
                Some(
                    BattleUiCommand::Defend { .. }
                        | BattleUiCommand::Flee { .. }
                        | BattleUiCommand::MagicSword { .. }
                        | BattleUiCommand::SetAi { .. }
                        | BattleUiCommand::SetProtect { .. }
                )
            ) {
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
                enabled[1] = self.pending.is_none()
                    && self.spell_data.is_some()
                    && commands.battle().party_magic().is_some()
                    && !commands
                        .battle()
                        .actor(source)
                        .and_then(|actor| actor.native_condition(15))
                        .unwrap_or(false);
                enabled[3] = self.pending.is_none()
                    && self.spell_data.is_some()
                    && self.inventory.is_some()
                    && !commands
                        .battle()
                        .actor(source)
                        .and_then(|actor| actor.native_condition(16))
                        .unwrap_or(false);
                enabled[4] = self.pending.is_none() && commands.can_lineup();
                enabled[5] = self.pending.is_none();
                enabled[6] = self.pending.is_none() && self.flee_supported;
                enabled[7] = self.pending.is_none() && commands.can_open_protect(source);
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
                        let magic_sword_visible =
                            Self::magic_sword_button_visible(commands, source);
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
                        let magic_sword_clicked = if skip_wheel_input || command.is_some() {
                            self.command_buttons.magic_sword_state = 0;
                            false
                        } else {
                            skin.magic_sword_input(
                                ui,
                                magic_sword_visible,
                                enabled,
                                scale,
                                &mut self.command_buttons,
                                spell_mouse,
                                true,
                            )
                        };
                        self.audio.append(&mut self.command_buttons.audio);
                        if magic_sword_clicked {
                            self.choose_magic_sword(commands);
                        }
                        if let Some(command) = command {
                            match command {
                                0 => {
                                    if self.begin_attack(commands) {
                                        self.target_frame = NativeTargetFrame::Opening;
                                    }
                                }
                                1 => {
                                    self.open_skill(commands);
                                }
                                3 => {
                                    self.open_item(commands);
                                }
                                4 => {
                                    self.open_lineup(commands);
                                }
                                5 => {
                                    self.open_ai(commands);
                                }
                                6 => {
                                    self.choose_flee();
                                }
                                7 => {
                                    self.open_protect(commands);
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
                            && !self.selecting_skill
                            && !self.selecting_item
                            && !self.selecting_ai
                            && !self.selecting_lineup
                            && !self.selecting_protect
                            && !matches!(
                                self.pending,
                                Some(
                                    BattleUiCommand::Defend { .. }
                                        | BattleUiCommand::Flee { .. }
                                        | BattleUiCommand::MagicSword { .. }
                                        | BattleUiCommand::SetAi { .. }
                                        | BattleUiCommand::SetProtect { .. }
                                )
                            )
                        {
                            skin.commands(ui, enabled, scale, &self.command_buttons);
                            if magic_sword_visible {
                                skin.magic_sword_button(
                                    ui,
                                    scale,
                                    self.command_buttons.magic_sword_state,
                                );
                            }
                        }
                    });
                if self.selecting_spell {
                    // This root was shown by the selector after global input dispatch.
                    self.draw_spell_menu(ui, commands, [false; 3], None, false);
                } else if self.selecting_skill {
                    self.draw_skill_menu(ui, commands, [false; 3], None, false);
                } else if self.selecting_item {
                    self.draw_item_menu(ui, commands, [false; 3], None, false);
                } else if self.selecting_ai {
                    self.draw_native_ai_window(
                        ui,
                        &skin,
                        source,
                        scale,
                        spell_selection::SpellMouseInput::default(),
                    );
                } else if self.selecting_lineup {
                    self.draw_native_lineup_window(
                        ui,
                        &skin,
                        commands,
                        scale,
                        spell_selection::SpellMouseInput::default(),
                    );
                } else if self.selecting_protect {
                    self.draw_native_protect_window(
                        ui,
                        &skin,
                        commands,
                        scale,
                        spell_selection::SpellMouseInput::default(),
                    );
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
                    } else if self.item.is_some() {
                        "选择物品目标"
                    } else if self.skill.is_some() {
                        "选择特技目标"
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
                } else if self.selecting_ai {
                    ui.text("AI策略");
                    for (index, label) in ["攻击", "物品", "特技", "仙术", "积极", "AI"]
                        .into_iter()
                        .enumerate()
                    {
                        let mark = if self.ai_toggles[index] { "[x]" } else { "[ ]" };
                        if ui.button(format!("{mark} {label}##battle-ai-{index}")) {
                            self.toggle_ai_option(index);
                        }
                    }
                    if ui.button("确定##battle-ai-ok") {
                        self.confirm_ai();
                    }
                } else if self.selecting_lineup {
                    ui.text("阵形调整");
                    for role in 0..5 {
                        let Some(actor) = commands.battle().actor(role) else {
                            continue;
                        };
                        let _disabled = ui.begin_disabled(actor.vitals.current.hp <= 0);
                        let mark = if self.lineup_selected_role == Some(role) {
                            ">"
                        } else {
                            " "
                        };
                        if ui.button(format!(
                            "{mark} {} (阵位{})##battle-lineup-role-{role}",
                            names[role], actor.formation
                        )) {
                            self.lineup_selected_role = Some(role);
                        }
                    }
                    if let Some(role) = self.lineup_selected_role {
                        for (index, label) in
                            ["水", "火", "雷", "风", "土", "中"].into_iter().enumerate()
                        {
                            let formation = index as i32 + 1;
                            if ui.button(format!(
                                "移至{label}({formation})##battle-lineup-slot-{formation}"
                            )) {
                                self.request_lineup_swap(commands, role, formation);
                            }
                        }
                    }
                } else if self.selecting_protect {
                    ui.text("援护对象");
                    for role in 1..=3 {
                        let Some(actor) = commands.battle().actor(role) else {
                            continue;
                        };
                        let _disabled = ui.begin_disabled(actor.vitals.current.hp <= 0);
                        let mark = if self.protect_choice == Some(role) {
                            "[x]"
                        } else {
                            "[ ]"
                        };
                        if ui.button(format!(
                            "{mark} {} (好感{})##battle-protect-role-{role}",
                            names[role], actor.favor
                        )) {
                            self.toggle_protect_role(commands, role);
                        }
                    }
                    if ui.button("确定##battle-protect-ok") {
                        self.confirm_protect();
                    }
                } else if self.selecting_skill {
                    ui.text("特技");
                    if let (Some(data), Some(magic)) = (
                        self.spell_data.as_ref().cloned(),
                        commands.battle().party_magic(),
                    ) {
                        let mut activated = None;
                        for row in spell_selection::skill_rows(
                            &data,
                            magic,
                            commands.battle(),
                            source,
                            self.inventory.as_ref(),
                        ) {
                            let executable = row.enabled
                                && self.skill_availability(commands, row.definition.id).is_ok();
                            let _disabled = ui.begin_disabled(!executable);
                            if ui.button(format!(
                                "{} (气{})##battle-skill-{}",
                                row.definition.name, row.definition.qi_cost, row.definition.id
                            )) && executable
                            {
                                activated = Some(row.definition.id);
                            }
                            if ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) {
                                ui.tooltip(|| {
                                    if !row.description().is_empty() {
                                        ui.text(row.description());
                                    }
                                    if !row.enabled {
                                        ui.text("条件不足，不能使用");
                                    } else if !executable {
                                        ui.text("该特技暂不支持使用");
                                    }
                                });
                            }
                        }
                        if let Some(skill) = activated {
                            self.begin_skill(commands, skill);
                        }
                    }
                } else if self.selecting_item {
                    ui.text("物品");
                    for (index, label) in ["恢复", "攻击", "辅助"].into_iter().enumerate() {
                        if index > 0 {
                            ui.same_line();
                        }
                        if ui.button(format!("{label}##battle-item-tab-{index}")) {
                            self.item_tab = index;
                            self.item_description.clear();
                        }
                    }
                    if let (Some(data), Some(inventory)) = (
                        self.spell_data.as_ref().cloned(),
                        self.inventory.as_ref().cloned(),
                    ) {
                        let mut activated = None;
                        for row in spell_selection::item_rows_with_charges(
                            &data,
                            &inventory,
                            self.item_tab,
                            commands.battle().spirit_bead_charges(),
                        ) {
                            let executable = row.enabled
                                && self.item_availability(commands, row.definition.id).is_ok();
                            let _disabled = ui.begin_disabled(!executable);
                            if ui.button(format!(
                                "{} x{}##battle-item-{}",
                                row.definition.name, row.count, row.definition.id
                            )) && executable
                            {
                                activated = Some(row.definition.id);
                            }
                            if ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) {
                                ui.tooltip(|| {
                                    if !row.description().is_empty() {
                                        ui.text(row.description());
                                    }
                                    if !row.enabled {
                                        ui.text("尚未蓄力，不能使用");
                                    } else if !executable {
                                        ui.text("该物品暂不支持在战斗中使用");
                                    }
                                });
                            }
                        }
                        if let Some(item_id) = activated {
                            self.begin_item(commands, item_id);
                        }
                    }
                    if ui.button("返回##battle-item-back") {
                        self.close_item();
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
                        if ui.button("特技") {
                            self.open_skill(commands);
                        }
                    }
                    {
                        let magic_sealed = commands
                            .battle()
                            .actor(source)
                            .and_then(|actor| actor.native_condition(15))
                            .unwrap_or(false);
                        let _disabled = ui.begin_disabled(
                            self.spell_data.is_none()
                                || commands.battle().party_magic().is_none()
                                || magic_sealed,
                        );
                        if ui.button("仙术") {
                            self.open_spells(commands);
                        }
                    }
                    {
                        let item_sealed = commands
                            .battle()
                            .actor(source)
                            .and_then(|actor| actor.native_condition(16))
                            .unwrap_or(false);
                        let _disabled = ui.begin_disabled(
                            self.spell_data.is_none() || self.inventory.is_none() || item_sealed,
                        );
                        if ui.button("物品") {
                            self.open_item(commands);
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
                        let _disabled =
                            ui.begin_disabled(self.pending.is_some() || !commands.can_lineup());
                        if ui.button("阵形") {
                            self.open_lineup(commands);
                        }
                    }
                    {
                        let _disabled = ui.begin_disabled(self.pending.is_some());
                        if ui.button("AI") {
                            self.open_ai(commands);
                        }
                    }
                    {
                        let _disabled = ui.begin_disabled(
                            self.pending.is_some() || !commands.can_open_protect(source),
                        );
                        if ui.button("援护") {
                            self.open_protect(commands);
                        }
                    }
                    {
                        let _disabled =
                            ui.begin_disabled(self.pending.is_some() || !self.flee_supported);
                        if ui.button("逃跑") {
                            self.choose_flee();
                        }
                        if !self.flee_supported
                            && ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            )
                        {
                            ui.tooltip_text("尚未实现，不能使用");
                        }
                    }
                }
                if ui.button("取消") {
                    self.back();
                }
            });
    }

    /// Native `CBSkillList` (`0x517bd3..0x517beb`, `0x51ad90..0x51b108`, `0x4dcd40..0x4dcf70`).
    /// Displays up to 6 owned `kind == 0` skills with Qi costs, hover highlight, and `$`-stripped
    /// descriptions; keeps skill command execution gated until native skill formulas are verified.
    fn draw_skill_menu(
        &mut self,
        ui: &Ui,
        commands: &BattleCommands,
        keys: [bool; 3],
        input: Option<spell_selection::SpellMouseInput>,
        canceled: bool,
    ) {
        let Some(source) = self.source else {
            self.close_skill();
            return;
        };
        let Some(data) = self.spell_data.as_ref().cloned() else {
            self.close_skill();
            return;
        };
        let Some(magic) = commands.battle().party_magic() else {
            self.close_skill();
            return;
        };
        let rows = spell_selection::skill_rows(
            &data,
            magic,
            commands.battle(),
            source,
            self.inventory.as_ref(),
        );
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::SKILL_PANEL;
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 battle skills")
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
                if self.skin.is_some() && canceled {
                    self.close_skill();
                    return;
                }
                let list = spell_selection::SKILL_LIST;
                let root = ui.window_pos();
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
                    let hovered = ((0..186).contains(&mouse[0]) && (4..116).contains(&mouse[1]))
                        .then(|| ((mouse[1] - 4) / 19) as usize)
                        .filter(|&row| row < rows.len());
                    if let Some(selected) = hovered {
                        if self.skill_hover != Some(selected) {
                            self.skill_hover = Some(selected);
                            self.skill_description = rows[selected].description().to_owned();
                        }
                        if input.first_clicked {
                            let row = &rows[selected];
                            if row.enabled
                                && self.skill_availability(commands, row.definition.id).is_ok()
                            {
                                if self.skin.is_some() {
                                    self.audio.push(super::audio_playback::AudioCue {
                                        name: "wa002".into(),
                                    });
                                }
                                self.begin_skill(commands, row.definition.id);
                                return;
                            } else if self.skin.is_some() {
                                self.audio.push(super::audio_playback::AudioCue {
                                    name: "wa004".into(),
                                });
                            }
                        }
                    } else {
                        self.skill_hover = None;
                    }
                    if ui.is_window_focused() && !rows.is_empty() {
                        let direction = if keys[0] {
                            Some(false)
                        } else if keys[1] {
                            Some(true)
                        } else {
                            None
                        };
                        if let Some(down) = direction {
                            let current = self.skill_hover.unwrap_or(0);
                            let next = if down {
                                (current + 1).min(rows.len() - 1)
                            } else {
                                current.saturating_sub(1)
                            };
                            self.skill_hover = Some(next);
                            self.skill_description = rows[next].description().to_owned();
                        }
                        if keys[2] {
                            if let Some(selected) = self.skill_hover {
                                let row = &rows[selected];
                                if row.enabled
                                    && self.skill_availability(commands, row.definition.id).is_ok()
                                {
                                    if self.skin.is_some() {
                                        self.audio.push(super::audio_playback::AudioCue {
                                            name: "wa002".into(),
                                        });
                                    }
                                    self.begin_skill(commands, row.definition.id);
                                    return;
                                } else if self.skin.is_some() {
                                    self.audio.push(super::audio_playback::AudioCue {
                                        name: "wa004".into(),
                                    });
                                }
                            }
                        }
                    }
                }
                if let Some(skin) = &self.skin {
                    skin.skill_panel(ui, scale);
                }
                let actor_qi = commands
                    .battle()
                    .actor(source)
                    .map_or(0, |actor| actor.vitals.current.qi);
                ui.get_window_draw_list().with_clip_rect(
                    [root[0] + list[0] * scale, root[1] + list[1] * scale],
                    [root[0] + list[2] * scale, root[1] + list[3] * scale],
                    || {
                        for (index, row) in rows.iter().enumerate() {
                            ui.set_cursor_pos([
                                list[0] * scale,
                                (list[1] + 4. + index as f32 * 19.) * scale,
                            ]);
                            let has_qi = actor_qi >= i32::from(row.definition.qi_cost);
                            let executable = row.enabled
                                && self.skill_availability(commands, row.definition.id).is_ok();
                            let _disabled = ui.begin_disabled(!executable);
                            ui.invisible_button(
                                format!("##skill-{}", row.definition.id),
                                [186. * scale, 19. * scale],
                            );
                            let hovered = ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) && (0..186).contains(&mouse[0])
                                && (4..116).contains(&mouse[1]);
                            let color = if executable {
                                [230. / 255., 224. / 255., 198. / 255., 1.0]
                            } else {
                                [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
                            };
                            for (text, position) in row
                                .columns()
                                .iter()
                                .zip(spell_selection::skill_row_text_positions(index))
                            {
                                draw_spell_text(
                                    text,
                                    [root[0] + position[0] * scale, root[1] + position[1] * scale],
                                    scale,
                                    color,
                                );
                            }
                            if hovered {
                                ui.tooltip(|| {
                                    if !row.description().is_empty() {
                                        ui.text(row.description());
                                    }
                                    if !has_qi {
                                        ui.text(format!(
                                            "气不足 (需要 {})",
                                            row.definition.qi_cost
                                        ));
                                    } else if !row.enabled {
                                        ui.text("条件不足，不能使用");
                                    } else if !executable {
                                        ui.text("该特技暂不支持使用");
                                    }
                                });
                            }
                        }
                    },
                );
                if let Some(skin) = &self.skin {
                    if let Some(row) = self.skill_hover.filter(|&row| row < rows.len()) {
                        skin.skill_selection(ui, scale, row);
                    }
                }
                for glyph in spell_selection::skill_description_glyphs(&self.skill_description) {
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
    }

    /// Native `CBItemList` (`0x517af3`, `0x519c50..0x51a250`, `0x4dd340..0x4dd640`, `0x4f95f0..0x4f9782`).
    /// Displays the 3 native tabs (`recover`, `attack`, `treasure`), 5-row scrollable item list
    /// with counts, hover highlight, and `$`-stripped descriptions; keeps item combat execution
    /// gated until native item combat formulas are verified.
    fn draw_item_menu(
        &mut self,
        ui: &Ui,
        commands: &BattleCommands,
        keys: [bool; 3],
        input: Option<spell_selection::SpellMouseInput>,
        canceled: bool,
    ) {
        if self.source.is_none() {
            self.close_item();
            return;
        }
        let Some(data) = self.spell_data.as_ref().cloned() else {
            self.close_item();
            return;
        };
        let Some(inventory) = self.inventory.as_ref().cloned() else {
            self.close_item();
            return;
        };
        let rows = spell_selection::item_rows_with_charges(
            &data,
            &inventory,
            self.item_tab,
            commands.battle().spirit_bead_charges(),
        );
        let max_first = rows.len().saturating_sub(5);
        self.item_scroll[self.item_tab] = self.item_scroll[self.item_tab].min(max_first);
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::ITEM_PANEL;
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 battle items")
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
                if self.skin.is_some() && canceled {
                    self.close_item();
                    return;
                }
                let list = spell_selection::ITEM_LIST;
                let root = ui.window_pos();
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
                let local_mouse = if input.is_some() && pointer_enabled {
                    [
                        (ui.io().mouse_pos[0] - root[0]) / scale,
                        (ui.io().mouse_pos[1] - root[1]) / scale,
                    ]
                } else {
                    [-1., -1.]
                };
                if let Some(input) = input {
                    if input.clicked {
                        for (index, rect) in spell_selection::ITEM_TAB_RECTS.iter().enumerate() {
                            if local_mouse[0] >= rect[0]
                                && local_mouse[0] < rect[2]
                                && local_mouse[1] >= rect[1]
                                && local_mouse[1] < rect[3]
                            {
                                if self.item_tab != index {
                                    self.item_tab = index;
                                    self.item_description.clear();
                                    if self.skin.is_some() {
                                        self.audio.push(super::audio_playback::AudioCue {
                                            name: "wa001".into(),
                                        });
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
                let rows = spell_selection::item_rows_with_charges(
                    &data,
                    &inventory,
                    self.item_tab,
                    commands.battle().spirit_bead_charges(),
                );
                let max_first = rows.len().saturating_sub(5);
                let mut first = self.item_scroll[self.item_tab].min(max_first);
                let mouse = if input.is_some() && pointer_enabled {
                    [
                        (local_mouse[0] - list[0]).floor() as i32,
                        (local_mouse[1] - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                if let Some(input) = input {
                    let wheel = ui.io().mouse_wheel;
                    if pointer_enabled && wheel != 0. && max_first > 0 {
                        if wheel > 0. {
                            first = first.saturating_sub(1);
                        } else {
                            first = (first + 1).min(max_first);
                        }
                    }
                    let hovered = ((0..186).contains(&mouse[0]) && (4..97).contains(&mouse[1]))
                        .then(|| first + ((mouse[1] - 4) / 19) as usize)
                        .filter(|&row| row < rows.len());
                    let mut activated_item = None;
                    if let Some(selected) = hovered {
                        if self.item_hover[self.item_tab] != Some(selected) {
                            self.item_hover[self.item_tab] = Some(selected);
                            self.item_description = rows[selected].description().to_owned();
                        }
                        if input.first_clicked {
                            let row = &rows[selected];
                            if row.enabled
                                && self.item_availability(commands, row.definition.id).is_ok()
                            {
                                activated_item = Some(row.definition.id);
                            } else if self.skin.is_some() {
                                self.audio.push(super::audio_playback::AudioCue {
                                    name: "wa004".into(),
                                });
                            }
                        }
                    } else {
                        self.item_hover[self.item_tab] = None;
                    }
                    if ui.is_window_focused() && !rows.is_empty() {
                        let direction = if keys[0] {
                            Some(false)
                        } else if keys[1] {
                            Some(true)
                        } else {
                            None
                        };
                        if let Some(down) = direction {
                            let current = self.item_hover[self.item_tab].unwrap_or(first);
                            let next = if down {
                                (current + 1).min(rows.len() - 1)
                            } else {
                                current.saturating_sub(1)
                            };
                            if next < first {
                                first = next;
                            } else if next >= first + 5 {
                                first = next - 4;
                            }
                            self.item_hover[self.item_tab] = Some(next);
                            self.item_description = rows[next].description().to_owned();
                        }
                        if keys[2] {
                            if let Some(selected) = self.item_hover[self.item_tab] {
                                let row = &rows[selected];
                                if row.enabled
                                    && self.item_availability(commands, row.definition.id).is_ok()
                                {
                                    activated_item = Some(row.definition.id);
                                } else if self.skin.is_some() {
                                    self.audio.push(super::audio_playback::AudioCue {
                                        name: "wa004".into(),
                                    });
                                }
                            }
                        }
                    }
                    self.item_scroll[self.item_tab] = first;
                    if let Some(item_id) = activated_item {
                        if self.begin_item(commands, item_id) && self.skin.is_some() {
                            self.audio.push(super::audio_playback::AudioCue {
                                name: "wa002".into(),
                            });
                        }
                        return;
                    }
                } else {
                    self.item_scroll[self.item_tab] = first;
                }
                let first = self.item_scroll[self.item_tab];
                if let Some(skin) = &self.skin {
                    skin.item_panel(ui, scale, self.item_tab);
                }
                ui.get_window_draw_list().with_clip_rect(
                    [root[0] + list[0] * scale, root[1] + list[1] * scale],
                    [root[0] + list[2] * scale, root[1] + list[3] * scale],
                    || {
                        for (visible, row) in rows.iter().skip(first).take(5).enumerate() {
                            let executable = row.enabled
                                && self.item_availability(commands, row.definition.id).is_ok();
                            ui.set_cursor_pos([
                                list[0] * scale,
                                (list[1] + 4. + visible as f32 * 19.) * scale,
                            ]);
                            let _disabled = ui.begin_disabled(!executable);
                            ui.invisible_button(
                                format!("##item-{}", row.definition.id),
                                [186. * scale, 19. * scale],
                            );
                            let hovered = ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) && (0..186).contains(&mouse[0])
                                && (4..97).contains(&mouse[1]);
                            let color = if executable {
                                if hovered {
                                    [1., 1., 128. / 255., 1.]
                                } else {
                                    [1., 1., 1., 1.]
                                }
                            } else {
                                [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
                            };
                            for (text, position) in row
                                .columns()
                                .iter()
                                .zip(spell_selection::item_row_text_positions(visible))
                            {
                                draw_spell_text(
                                    text,
                                    [root[0] + position[0] * scale, root[1] + position[1] * scale],
                                    scale,
                                    color,
                                );
                            }
                            if hovered {
                                ui.tooltip(|| {
                                    if !row.description().is_empty() {
                                        ui.text(row.description());
                                    }
                                    if !row.enabled {
                                        ui.text("尚未蓄力，不能使用");
                                    } else if !executable {
                                        ui.text("该物品暂不支持在战斗中使用");
                                    }
                                });
                            }
                        }
                    },
                );
                if let Some(skin) = &self.skin {
                    if let Some(row) = self.item_hover[self.item_tab]
                        .filter(|&row| row >= first && row < (first + 5).min(rows.len()))
                    {
                        skin.spell_selection(ui, scale, row - first);
                    }
                    let mut scroll = SpellScroll::default();
                    scroll.update(rows.len(), [-1, -1], 0, false, false, 0.);
                    scroll.first = first;
                    skin.spell_scroll(ui, scale, &scroll.pieces());
                }
                for glyph in spell_selection::item_description_glyphs(&self.item_description) {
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
    }

    fn draw_native_ai_window(
        &mut self,
        ui: &Ui,
        skin: &BattleUiSkin,
        source: usize,
        scale: f32,
        input: spell_selection::SpellMouseInput,
    ) {
        let [width, height] = ui.io().display_size;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let [left, top, right, bottom] = super::ui_skin::AI_WINDOW_PANEL;
        let mut action = None;
        ui.window("PAL3 native battle AI")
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
                action = skin.ai_window(
                    ui,
                    source,
                    self.ai_toggles,
                    scale,
                    input,
                    &mut self.ai_ok_pressed,
                );
            });
        match action {
            Some(super::ui_skin::AiWindowAction::Toggle(index)) => self.toggle_ai_option(index),
            Some(super::ui_skin::AiWindowAction::Confirm) => {
                self.confirm_ai();
            }
            None => {}
        }
    }

    fn draw_native_lineup_window(
        &mut self,
        ui: &Ui,
        skin: &BattleUiSkin,
        commands: &BattleCommands,
        scale: f32,
        input: spell_selection::SpellMouseInput,
    ) {
        let [width, height] = ui.io().display_size;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let [left, top, right, bottom] = super::ui_skin::LINEUP_WINDOW_PANEL;
        let formations = std::array::from_fn(|role| {
            commands
                .battle()
                .actor(role)
                .map(|actor| (actor.formation, actor.vitals.current.hp > 0))
        });
        let mut swap = None;
        ui.window("PAL3 native battle lineup")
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
                swap = skin.lineup_window(
                    ui,
                    formations,
                    scale,
                    input,
                    &mut self.lineup_drag_role,
                    &mut self.lineup_drag_offset,
                    &mut self.lineup_selected_role,
                );
            });
        if let Some((role, formation)) = swap {
            self.request_lineup_swap(commands, role, formation);
        }
    }

    fn draw_native_protect_window(
        &mut self,
        ui: &Ui,
        skin: &BattleUiSkin,
        commands: &BattleCommands,
        scale: f32,
        input: spell_selection::SpellMouseInput,
    ) {
        let [width, height] = ui.io().display_size;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let [left, top, right, bottom] = super::ui_skin::PROTECT_WINDOW_PANEL;
        let mut action = None;
        ui.window("PAL3 native battle protect")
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
                action = skin.protect_window(
                    ui,
                    commands.battle(),
                    self.protect_choice,
                    scale,
                    input,
                    &mut self.protect_ok_pressed,
                );
            });
        match action {
            Some(super::ui_skin::ProtectWindowAction::Toggle(role)) => {
                self.toggle_protect_role(commands, role);
            }
            Some(super::ui_skin::ProtectWindowAction::Confirm) => {
                self.confirm_protect();
            }
            None => {}
        }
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
    fn ai_window_toggle_coupling_sounds_and_confirm_match_native() {
        let (_, mut commands) = spell_commands();
        commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);

        let mut ui = BattleUi::default();
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_ai(&commands));
        assert!(ui.selecting_ai());
        // Initial toggles: all off except affirmative = !negative = true.
        assert_eq!(ui.ai_toggles(), [false, false, false, false, true, false]);

        // Clicking attack/item/skill/magic/affirmative while master AI is OFF plays wa004 and does not enable.
        for index in 0..5 {
            ui.toggle_ai_option(index);
            assert_eq!(ui.audio.pop().unwrap().name, "wa004");
        }
        assert_eq!(ui.ai_toggles(), [false, false, false, false, true, false]);

        // Confirming with no changes closes window without queuing SetAi.
        assert!(!ui.confirm_ai());
        assert!(!ui.selecting_ai());
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());

        // Reopen, toggle master AI ON -> forces attack ON and plays wa001.
        assert!(ui.open_ai(&commands));
        ui.toggle_ai_option(5);
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        assert_eq!(ui.ai_toggles(), [true, false, false, false, true, true]);

        // Toggle magic ON and affirmative OFF -> both succeed with wa001.
        ui.toggle_ai_option(3);
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        ui.toggle_ai_option(4);
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        assert_eq!(ui.ai_toggles(), [true, false, false, true, false, true]);

        // Toggling attack OFF clears item/skill/magic AND master AI (native 0x4dd8d2).
        ui.toggle_ai_option(0);
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        assert_eq!(ui.ai_toggles(), [false, false, false, false, false, false]);

        // Re-enable master AI + magic, confirm, and apply.
        ui.toggle_ai_option(5);
        ui.toggle_ai_option(3);
        ui.audio.clear();
        assert!(ui.confirm_ai());
        assert_eq!(ui.audio.pop().unwrap().name, "wa001");
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());
        let saved = commands.battle().actor(0).unwrap().ai;
        assert_eq!(
            saved,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: false,
                item: false,
                negative: true,
                enabled: true,
            }
        );
    }

    #[test]
    fn lineup_window_swaps_formations_respects_dead_slot_lock_and_cancels() {
        let mut actors = std::array::from_fn(|_| None);
        let alive_res = Resources {
            hp: 100,
            qi: 0,
            mp: 10,
        };
        let dead_res = Resources {
            hp: 0,
            qi: 0,
            mp: 10,
        };
        let mut hero = PhysicalActor::new(5, Attributes::default(), alive_res);
        hero.formation = 1;
        let mut ally = PhysicalActor::new(5, Attributes::default(), alive_res);
        ally.formation = 3;
        let mut fallen = PhysicalActor::new(5, Attributes::default(), dead_res);
        fallen.formation = 4;
        let mut enemy = PhysicalActor::new(5, Attributes::default(), alive_res);
        enemy.formation = 1;
        actors[0] = Some(hero);
        actors[1] = Some(ally);
        actors[2] = Some(fallen);
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 0, 0);
        battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        let mut commands = BattleCommands::new(battle);
        commands.set_active(true);

        let mut ui = BattleUi::default();
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_lineup(&commands));
        assert!(ui.selecting_lineup());

        // Swapping onto a dead party member's formation slot (4) is rejected (native 0x4f0700).
        assert!(!ui.request_lineup_swap(&commands, 0, 4));
        // Dragging a dead party member (slot 2) is rejected.
        assert!(!ui.request_lineup_swap(&commands, 2, 5));

        // Swapping hero (formation 1) onto ally's slot (formation 3) swaps both and keeps window open.
        assert!(ui.request_lineup_swap(&commands, 0, 3));
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());
        assert_eq!(commands.battle().actor(0).unwrap().formation, 3);
        assert_eq!(commands.battle().actor(1).unwrap().formation, 1);
        assert!(ui.selecting_lineup());
        assert_eq!(ui.selected_source(), Some(0));

        // Moving hero to center formation (6) updates hero without touching ally.
        assert!(ui.request_lineup_swap(&commands, 0, 6));
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());
        assert_eq!(commands.battle().actor(0).unwrap().formation, 6);
        assert_eq!(commands.battle().actor(1).unwrap().formation, 1);

        // Closing Lineup returns to the command wheel for actor 0.
        ui.close_lineup();
        assert!(!ui.selecting_lineup());
        assert_eq!(ui.selected_source(), Some(0));
    }

    #[test]
    fn protect_window_requires_center_formation_toggles_confirms_and_clears_on_death() {
        let mut actors = std::array::from_fn(|_| None);
        let attrs = Attributes {
            hp: 100,
            ..Attributes::default()
        };
        let alive_res = Resources {
            hp: 100,
            qi: 0,
            mp: 10,
        };
        let low_res = Resources {
            hp: 10,
            qi: 0,
            mp: 10,
        };
        let dead_res = Resources {
            hp: 0,
            qi: 0,
            mp: 10,
        };
        let mut hero = PhysicalActor::new(5, attrs, alive_res);
        hero.formation = 1;
        let mut xuejian = PhysicalActor::new(5, attrs, low_res);
        xuejian.formation = 2;
        xuejian.favor = 75;
        let mut longkui = PhysicalActor::new(5, attrs, dead_res);
        longkui.formation = 3;
        let mut zixuan = PhysicalActor::new(5, attrs, alive_res);
        zixuan.formation = 4;
        zixuan.favor = 40;
        let mut enemy = PhysicalActor::new(5, attrs, alive_res);
        enemy.formation = 1;
        actors[0] = Some(hero);
        actors[1] = Some(xuejian);
        actors[2] = Some(longkui);
        actors[3] = Some(zixuan);
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 0, 0);
        battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        battle
            .timeline_mut()
            .set_progress(1, READY_THRESHOLD, 0, false);
        let mut commands = BattleCommands::new(battle);
        commands.set_active(true);

        let mut ui = BattleUi::default();
        // Hero not in formation 6: Protect is disabled (native 0x4dc379..0x4dc391).
        assert!(ui.select_source(&commands, 0));
        assert!(!commands.can_open_protect(0));
        assert!(!ui.open_protect(&commands));

        // Move hero into center formation 6 via Lineup; Protect is now enabled for slot 0 only.
        assert!(commands.swap_party_formation(0, 6));
        assert!(commands.can_open_protect(0));
        assert!(!commands.can_open_protect(1));

        // Open Protect window, confirm unchanged -> closes without queuing SetProtect.
        assert!(ui.open_protect(&commands));
        assert!(ui.selecting_protect());
        assert!(!ui.confirm_protect());
        assert!(!ui.selecting_protect());
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());
        assert_eq!(commands.protect_target(), None);

        // Open Protect window, dead heroine (slot 2) cannot be toggled; radio-toggle 1 -> 3 -> 1.
        assert!(ui.open_protect(&commands));
        assert!(!ui.toggle_protect_role(&commands, 2));
        assert!(ui.toggle_protect_role(&commands, 1));
        assert_eq!(ui.protect_choice(), Some(1));
        assert!(ui.toggle_protect_role(&commands, 3));
        assert_eq!(ui.protect_choice(), Some(3));
        assert!(ui.toggle_protect_role(&commands, 3));
        assert_eq!(ui.protect_choice(), None);
        assert!(ui.toggle_protect_role(&commands, 1));
        assert!(ui.confirm_protect());
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());
        assert_eq!(commands.protect_target(), Some(1));

        // Native 0x4eed60 CanProtectRole: hero in formation 6 with HP>=50% and target HP<=10%.
        assert!(commands.battle().can_protect_role(1));
        assert!(!commands.battle().can_protect_role(3));

        // Native 0x5136d0: death of protected role clears actor[0].protect_role.
        commands.battle_mut_for_test().mutate_hp_for_test(1, -10);
        let disabled = commands.battle_mut_for_test().normalize_resources();
        assert!(disabled[1]);
        assert_eq!(commands.protect_target(), None);
        assert!(!commands.battle().can_protect_role(1));
    }

    #[test]
    fn skill_window_lists_owned_skills_updates_description_and_closes_on_cancel() {
        use crate::openpal3::{
            combat::timeline::READY_THRESHOLD, loaders::stats::test_data_with_magic,
            states::magic::MagicState,
        };
        use fileformats::pal3::gdb::MagicDefinition;

        let mut definitions = Vec::new();
        for idx in 0..7u32 {
            definitions.push(MagicDefinition {
                id: 4101 + idx,
                name: format!("特技{idx}"),
                description: format!("前缀$描述{idx}"),
                kind: 0,
                qi_cost: 20 + idx as i32 * 5,
                usable_by: [true, false, false, false, false],
                ..Default::default()
            });
        }
        // Non-skill magic (`kind == 2`) must not appear in `CBSkillList`.
        definitions.push(MagicDefinition {
            id: 301,
            name: "风咒".into(),
            description: "仙术$风属性".into(),
            kind: 2,
            mp_cost: 10,
            usable_by: [true; 5],
            ..Default::default()
        });
        let data = Rc::new(test_data_with_magic(&definitions));
        let mut magic = MagicState::default();
        for def in &definitions {
            assert!(magic.learn(0, def.id, &data));
        }

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = Default::default();
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 50,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 25,
                mp: 50,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 50,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
        let mut battle = BattleState::new(actors, Opening::Normal, 0, 0).with_party_magic(magic);
        battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        let mut commands = BattleCommands::new(battle);
        commands.set_active(true);

        // Native 0x4f91b0 (`FillSkillList`): up to 6 owned `kind == 0` skills, excluding `kind == 2`.
        let rows = spell_selection::skill_rows(
            &data,
            commands.battle().party_magic().unwrap(),
            commands.battle(),
            0,
            None,
        );
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].columns(), ["特技0".to_string(), "20".to_string()]);
        assert_eq!(rows[0].description(), "描述0");
        assert_eq!(rows[5].definition.id, 4106);
        assert!(rows[0].enabled);

        let mut ui = BattleUi::default();
        ui.spell_data = Some(data);
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_skill(&commands));
        assert!(ui.selecting_skill());
        assert_eq!(ui.skill_description(), "");

        // Hover row 1 inside SKILL_LIST ([5+39, 237+110] = [44, 347], row 1 at y = 347+4+19+5 = 375).
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().add_mouse_pos_event([120., 375.]);
        for _ in 0..2 {
            ui.draw_skill_menu(
                ctx.frame(),
                &commands,
                [false; 3],
                Some(spell_selection::SpellMouseInput {
                    clicked: false,
                    first_clicked: false,
                    held: false,
                }),
                false,
            );
            assert!(ctx.render().total_vtx_count > 0);
        }
        assert_eq!(ui.skill_description(), "描述1");

        // Clicking a skill row keeps unverified skill execution gated (no pending command).
        ui.draw_skill_menu(
            ctx.frame(),
            &commands,
            [false; 3],
            Some(spell_selection::SpellMouseInput {
                clicked: true,
                first_clicked: true,
                held: true,
            }),
            false,
        );
        let _ = ctx.render();
        assert!(ui.selecting_skill());
        assert!(ui.apply_pending(&mut commands).unwrap().is_none());

        // Cancel closes CBSkillList and clears hover/description.
        ui.close_skill();
        assert!(!ui.selecting_skill());
        assert_eq!(ui.skill_description(), "");
    }

    #[test]
    fn item_window_filters_tabs_hovers_and_cancels() {
        use crate::openpal3::{
            combat::timeline::READY_THRESHOLD, loaders::stats::test_data_with_items,
            states::inventory::InventoryState,
        };
        use fileformats::pal3::gdb::ItemDefinition;

        let mut recover_hp = ItemDefinition {
            id: 6001,
            name: "止血草".into(),
            description: "头$恢复精100".into(),
            category: 1,
            ..Default::default()
        };
        recover_hp.amounts[0] = 100;

        let mut revive = ItemDefinition {
            id: 6002,
            name: "还魂香".into(),
            description: "头$复活".into(),
            category: 1,
            ..Default::default()
        };
        revive.conditions[24] = 2;

        let attack_item = ItemDefinition {
            id: 6201,
            name: "雷火珠".into(),
            description: "头$全体伤害".into(),
            category: 2,
            ..Default::default()
        };

        let mut treasure_item = ItemDefinition {
            id: 6050,
            name: "解毒草".into(),
            description: "头$解风毒".into(),
            category: 1,
            ..Default::default()
        };
        treasure_item.conditions[0] = 2;

        let spirit_bead = ItemDefinition {
            id: 6119,
            name: "土灵珠".into(),
            description: "头$灵珠".into(),
            category: 2,
            ..Default::default()
        };

        let data = Rc::new(test_data_with_items(&[
            recover_hp,
            revive,
            attack_item,
            treasure_item,
            spirit_bead,
        ]));
        let mut inventory = InventoryState::default();
        inventory.add_stack(6001, 5);
        inventory.add_stack(6002, 2);
        inventory.add_stack(6201, 3);
        inventory.add_stack(6050, 4);
        inventory.add_stack(6119, 1);

        // Native 0x40d010 cases 14 (recover), 2 (attack), 15 (treasure).
        let tab0 = spell_selection::item_rows(&data, &inventory, 0);
        assert_eq!(tab0.len(), 2);
        assert_eq!(tab0[0].columns(), ["止血草".to_string(), "5".to_string()]);
        assert_eq!(tab0[0].description(), "恢复精100");
        assert_eq!(tab0[1].definition.id, 6002);

        let tab1 = spell_selection::item_rows(&data, &inventory, 1);
        assert_eq!(tab1.len(), 2);
        assert_eq!(tab1[0].definition.id, 6119);
        assert!(
            !tab1[0].enabled,
            "uncharged spirit bead 6119 must be disabled"
        );
        assert_eq!(tab1[1].definition.id, 6201);
        assert!(tab1[1].enabled);

        let tab2 = spell_selection::item_rows(&data, &inventory, 2);
        assert_eq!(tab2.len(), 1);
        assert_eq!(tab2[0].definition.id, 6050);

        let mut actors: [Option<PhysicalActor>; 11] = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 50,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 50,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 50,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
        let mut battle = BattleState::new(actors, Opening::Normal, 0, 0);
        battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        let mut commands = BattleCommands::new(battle);
        commands.set_active(true);

        let mut ui = BattleUi::default();
        ui.spell_data = Some(data);
        ui.set_inventory(inventory);
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_item(&commands));
        assert!(ui.selecting_item());
        assert_eq!(ui.item_tab(), 0);
        assert_eq!(ui.item_description(), "");

        // Hover row 1 inside ITEM_LIST ([6+39, 278+78] = [45, 356], row 1 at y = 356+4+19+5 = 384).
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800., 600.];
        ctx.io_mut().config_input_trickle_event_queue = false;
        ctx.fonts().build_rgba32_texture();
        ctx.io_mut().add_mouse_pos_event([120., 384.]);
        for _ in 0..2 {
            ui.draw_item_menu(
                ctx.frame(),
                &commands,
                [false; 3],
                Some(spell_selection::SpellMouseInput::default()),
                false,
            );
            ctx.render();
        }
        assert_eq!(ui.item_description(), "复活");

        // Click tab 1 ("attack"): ITEM_PANEL [6, 278] + tab1 [72, 27, 104, 59] -> [94, 321].
        ctx.io_mut().add_mouse_pos_event([94., 321.]);
        ui.draw_item_menu(
            ctx.frame(),
            &commands,
            [false; 3],
            Some(spell_selection::SpellMouseInput {
                clicked: true,
                first_clicked: true,
                held: true,
            }),
            false,
        );
        ctx.render();
        assert_eq!(ui.item_tab(), 1);
        assert_eq!(ui.item_description(), "");
        ui.close_item();
        assert!(!ui.selecting_item());
    }

    #[test]
    fn magic_sword_wheel_button_visibility_matches_native_threshold() {
        use crate::openpal3::combat::sword::MagicSwordCharge;
        let mut actors: [Option<PhysicalActor>; 11] = std::array::from_fn(|_| None);
        let mut hero = PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 50,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 50,
            },
        );
        hero.magic_sword = true;
        hero.magic_sword_charge = Some(MagicSwordCharge {
            spell_id: 2224,
            gain_per_marker: 10,
            charge: 199.9,
        });
        actors[0] = Some(hero);
        actors[1] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
        let battle = BattleState::new(actors, Opening::Normal, 0, 0);
        let mut commands = BattleCommands::new(battle);
        // Native 0x4dc284 uses strict `charge > 199.9f` (`test ah, 0x41; jnz hide`).
        assert!(!BattleUi::magic_sword_button_visible(&commands, 0));
        assert!(!BattleUi::magic_sword_button_visible(&commands, 1));

        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .magic_sword_charge
            .as_mut()
            .unwrap()
            .charge = 200.0;
        assert!(BattleUi::magic_sword_button_visible(&commands, 0));
        assert!(!BattleUi::magic_sword_button_visible(&commands, 1));
    }

    #[test]
    fn speech_bubble_fades_and_expires_after_native_duration() {
        let mut ui = BattleUi::default();
        ui.now = 10.0;
        ui.show_speech_bubble(
            "快点结束吧！",
            [0.0, 0.2],
            40,
            super::super::ui_skin::DIALOG_BUBBLE_DURATION,
        );
        let bubble = ui.speech_bubble().expect("speech bubble should be active");
        assert_eq!(bubble.jitter_x, 31);
        assert_eq!(bubble.alpha(10.0), Some(255));
        assert_eq!(bubble.alpha(11.0), Some(127));
        assert_eq!(bubble.alpha(12.0), Some(0));
        assert_eq!(bubble.alpha(12.01), None);

        ui.now = 12.5;
        let mut imgui = imgui::Context::create();
        imgui.io_mut().display_size = [800., 600.];
        let _ = imgui.fonts().build_rgba32_texture();
        let frame = imgui.new_frame();
        ui.draw_speech_bubble(frame);
        let _ = imgui.render();
        assert!(ui.speech_bubble().is_none());
    }

    #[test]
    fn skill_and_item_row_enablement_matches_native_checks() {
        use crate::openpal3::states::inventory::InventoryState;
        use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = Default::default();
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 120,
                qi: 100,
                mp: 40,
                ..Default::default()
            },
            Resources {
                hp: 120,
                qi: 30,
                mp: 25,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
        actors[6] = actors[5].clone();

        // 0x1006 requires (leader_level + 20) * alive_enemies * 2 = (10 + 20) * 2 * 2 = 120.
        let battle_low_money = BattleState::new(actors.clone(), Opening::Normal, 0, 100);
        let battle_ok_money = BattleState::new(actors, Opening::Normal, 0, 1000);

        let base = MagicDefinition {
            id: 4101,
            kind: 0,
            qi_cost: 20,
            prerequisite: -1,
            usable_by: [true; 5],
            ..Default::default()
        };
        assert!(spell_selection::skill_row_enabled(
            &battle_low_money,
            0,
            &base,
            None
        ));

        let too_much_qi = MagicDefinition {
            qi_cost: 35,
            ..base.clone()
        };
        assert!(!spell_selection::skill_row_enabled(
            &battle_low_money,
            0,
            &too_much_qi,
            None
        ));

        let hp_gate = MagicDefinition {
            prerequisite: 0,
            prerequisite_value: 150,
            ..base.clone()
        };
        assert!(!spell_selection::skill_row_enabled(
            &battle_low_money,
            0,
            &hp_gate,
            None
        ));

        let throw_money = MagicDefinition {
            id: 0x1006,
            prerequisite: 10,
            prerequisite_value: 50,
            ..base.clone()
        };
        assert!(!spell_selection::skill_row_enabled(
            &battle_low_money,
            0,
            &throw_money,
            None
        ));
        assert!(spell_selection::skill_row_enabled(
            &battle_ok_money,
            0,
            &throw_money,
            None
        ));

        let thousand_money = MagicDefinition {
            id: 0x10d1,
            prerequisite: 10,
            prerequisite_value: 50,
            ..base.clone()
        };
        assert!(!spell_selection::skill_row_enabled(
            &battle_low_money,
            0,
            &thousand_money,
            None
        ));
        assert!(spell_selection::skill_row_enabled(
            &battle_ok_money,
            0,
            &thousand_money,
            None
        ));

        let item_gate = MagicDefinition {
            prerequisite: 16,
            ..base
        };
        let mut inv = InventoryState::default();
        assert!(!spell_selection::skill_row_enabled(
            &battle_ok_money,
            0,
            &item_gate,
            Some(&inv)
        ));
        inv.add_stack(0x17e1, 1);
        assert!(spell_selection::skill_row_enabled(
            &battle_ok_money,
            0,
            &item_gate,
            Some(&inv)
        ));

        let mut normal_item = ItemDefinition {
            id: 6001,
            category: 1,
            name: "止血草".into(),
            ..Default::default()
        };
        normal_item.amounts[0] = 100;
        let mut spirit_bead = ItemDefinition {
            id: 6119,
            category: 1,
            name: "水灵珠".into(),
            ..Default::default()
        };
        spirit_bead.amounts[0] = 100;
        let data =
            crate::openpal3::loaders::stats::test_data_with_items(&[normal_item, spirit_bead]);
        inv.add_stack(6001, 2);
        inv.add_stack(6119, 1);
        let item_rows = spell_selection::item_rows(&data, &inv, 0);
        assert_eq!(item_rows.len(), 2);
        assert!(item_rows[0].enabled);
        assert!(!item_rows[1].enabled);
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
                let eligible = case["eligible"] == true;
                assert_eq!(panel.spell, Some(spell), "{case} {size:?}");
                assert!(!panel.selecting_spell);
                let queued = commands.queue_player_spell(0, spell, SpellTargets::Single(5), &data);
                let id = queued.unwrap();
                let meter = commands.battle().timeline().meter(0).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (11500, 0, false, true)
                );
                assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 1000);
                assert_eq!(commands.battle().party_magic().unwrap(), &magic);
                let events = commands.advance_to(0.).unwrap();
                if eligible {
                    assert_eq!(
                        events,
                        vec![super::super::commands::CommandEvent::CombinedReady {
                            id,
                            source: 0,
                            combined_id: combined,
                        }]
                    );
                } else {
                    assert!(events.iter().any(|event| matches!(
                        event,
                        super::super::commands::CommandEvent::SpellPreparing { id: started, .. }
                            if *started == id
                    )));
                }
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

    #[test]
    fn ally_healing_and_poison_cure_spells_select_and_resolve_natively() {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let make_heal = |id, target_mode, mode, amount, cure_wind| {
            let mut def = MagicDefinition {
                id,
                name: format!("Heal{id}"),
                kind: 1,
                elements: [false, false, true, false, false],
                mp_cost: 5,
                target_mode,
                usable_by: [true; 5],
                prerequisite: -1,
                allow_moving_target: true,
                ..Default::default()
            };
            def.resource_modes[0] = mode;
            def.resource_amounts[0] = amount;
            if cure_wind {
                def.conditions[0] = 2;
            }
            def
        };
        let data = Rc::new(test_data_with_magic(&[
            make_heal(401, 1, 0, 40, false),
            make_heal(402, 1, 1, 25, false),
            make_heal(403, 1, 2, 0, false),
            make_heal(404, 2, 0, 30, true),
        ]));

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                mp: 100,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 100,
            },
        ));
        actors[1] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                mp: 50,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 60,
                qi: 0,
                mp: 50,
            },
        ));
        actors[2] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                mp: 50,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 50,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 300,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 300,
                qi: 0,
                mp: 0,
            },
        ));
        let mut magic_state = MagicState::default();
        for id in [401, 402, 403, 404] {
            magic_state.learn(0, id, &data);
        }
        let mut battle = BattleState::new(actors.clone(), Opening::PartyReady, 1, 0)
            .with_party_magic(magic_state.clone());

        // Default ally selection picks lowest HP ratio (slot 1: 60/200 < 150/200), skipping dead slot 2.
        let ally_mask = spell_selection::eligible_for_mode(&battle, 1);
        assert!(ally_mask[0] && ally_mask[1] && !ally_mask[2] && !ally_mask[5]);
        assert_eq!(
            super::super::target_selection::ally_default(&battle, ally_mask, [false; 5]),
            Some(1)
        );
        // Poison-cure priority (0x5038cc): poisoned slot 0 overrides lower-HP slot 1.
        battle.set_poison(0, 0, true).unwrap();
        assert_eq!(
            super::super::target_selection::ally_default(
                &battle,
                ally_mask,
                [true, false, false, false, false],
            ),
            Some(0)
        );

        // UI target selection & highlighting for single (401) and group (404) ally spells.
        let commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic_state),
        );
        let mut ui = BattleUi::default();
        ui.spell_data = Some(data.clone());
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_spells(&commands));
        assert!(ui.spell_row_enabled(401));
        assert!(ui.spell_row_enabled(402));
        assert!(ui.spell_row_enabled(403));
        assert!(ui.spell_row_enabled(404));
        assert!(ui.begin_spell(&commands, 401));
        assert_eq!(ui.target, Some(1));
        assert_eq!(
            spell_selection::targets(commands.battle(), 1, ui.target.unwrap()),
            Some(SpellTargets::Single(1))
        );
        assert!(ui.open_spells(&commands));
        assert!(ui.begin_spell(&commands, 404));
        let Some(SpellTargets::Group(group_highlight)) =
            spell_selection::targets(commands.battle(), 2, ui.target.unwrap())
        else {
            panic!("expected group ally target mask for spell 404");
        };
        assert!(
            group_highlight[0] && group_highlight[1] && !group_highlight[2] && !group_highlight[5]
        );

        // Validation rejects enemy target and dead ally for kind == 1.
        assert_eq!(
            battle
                .resolve_player_spell(0, 401, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data,)
                .unwrap_err(),
            SpellError::InvalidTarget
        );
        assert_eq!(
            battle
                .resolve_player_spell(0, 401, SpellTargets::Single(2), [true; ACTOR_SLOTS], &data,)
                .unwrap_err(),
            SpellError::InvalidTarget
        );

        // Mode 0 (flat heal) on slot 1: positive hp_change and MP deduction.
        let before_hp1 = battle.actor(1).unwrap().vitals.current.hp;
        let report0 = battle
            .resolve_player_spell(0, 401, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(report0.targets[0].hp_change > 0);
        assert_eq!(report0.mp_change, -5);
        assert_eq!(
            battle.actor(1).unwrap().vitals.current.hp,
            before_hp1 + report0.targets[0].hp_change
        );

        // Mode 1 (percent-of-max HP) on slot 1.
        let report1 = battle
            .resolve_player_spell(0, 402, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(report1.targets[0].hp_change > 0);

        // Mode 2 (full restore) on slot 1 restores exact max_hp.
        let report2 = battle
            .resolve_player_spell(0, 403, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 200);
        assert!(report2.targets[0].hp_change >= 0);

        // Group heal + wind poison cure (404) heals alive allies and clears slot 0's wind poison.
        let group_mask = spell_selection::eligible_for_mode(&battle, 2);
        let report_group = battle
            .resolve_player_spell(
                0,
                404,
                SpellTargets::Group(group_mask),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(report_group.targets.len(), 2);
        assert!(report_group.targets[0].poison_changed);
        assert!(!battle.actor(0).unwrap().poison.active[0]);
        assert!(battle.actor(0).unwrap().vitals.current.hp > 150);
    }

    #[test]
    fn stat_buff_and_debuff_conditions_match_native_formulas_and_timers() {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let make_cond = |id, kind, target_mode, cond_idx, req| {
            let mut def = MagicDefinition {
                id,
                name: format!("Cond{id}"),
                kind,
                elements: [false, false, false, false, true],
                mp_cost: 5,
                target_mode,
                usable_by: [true; 5],
                prerequisite: -1,
                allow_moving_target: true,
                ..Default::default()
            };
            def.conditions[cond_idx] = req;
            def
        };
        let data = Rc::new(test_data_with_magic(&[
            make_cond(501, 1, 1, 5, 1),  // Attack Up (condition 6)
            make_cond(502, 1, 1, 11, 1), // Speed Up (condition 12)
            make_cond(503, 2, 3, 6, 1),  // Attack Down (condition 7)
            make_cond(504, 2, 3, 8, 1),  // Defense Down (condition 9)
        ]));

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                mp: 100,
                attack: 100,
                defense: 80,
                speed: 8,
                luck: 20,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 0,
                mp: 100,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 300,
                attack: 100,
                defense: 80,
                speed: 8,
                luck: 20,
                ..Default::default()
            },
            Resources {
                hp: 300,
                qi: 0,
                mp: 0,
            },
        ));
        let mut magic_state = MagicState::default();
        for id in [501, 502, 503, 504] {
            magic_state.learn(0, id, &data);
        }
        let mut battle =
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic_state);

        // Apply Attack Up (+25%) on slot 0: 100 -> 125; skill prerequisite uses effective attack.
        battle
            .resolve_player_spell(0, 501, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().effective_attack(), 125);
        assert_eq!(battle.actor(0).unwrap().native_condition(6), Some(true));
        let atk_skill = MagicDefinition {
            id: 6001,
            kind: 0,
            prerequisite: 3,
            prerequisite_value: 120,
            usable_by: [true; 5],
            ..Default::default()
        };
        assert!(spell_selection::skill_row_enabled(
            &battle, 0, &atk_skill, None
        ));

        // Apply Speed Up (+25%) on slot 0: 8 -> 10, timeline rate updates from (8+4)*5=60 to (10+4)*5=70.
        assert_eq!(battle.timeline().meter(0).unwrap().ready_rate, 60);
        battle
            .resolve_player_spell(0, 502, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().effective_speed(), 10);
        assert_eq!(battle.timeline().meter(0).unwrap().ready_rate, 70);

        // Apply Attack Down & Defense Down (-25%) on enemy slot 5: 100 -> 75, 80 -> 60.
        battle
            .resolve_player_spell(0, 503, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
            .unwrap();
        battle
            .resolve_player_spell(0, 504, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(5).unwrap().effective_attack(), 75);
        assert_eq!(battle.actor(5).unwrap().effective_defense(), 60);

        // Paired mutual cancellation: setting Attack Down clears Attack Up.
        battle
            .actor_mut_for_test(0)
            .unwrap()
            .stat_modifiers
            .set(1, true, false);
        assert_eq!(battle.actor(0).unwrap().effective_attack(), 75);
        assert_eq!(battle.actor(0).unwrap().native_condition(6), Some(false));
        assert_eq!(battle.actor(0).unwrap().native_condition(7), Some(true));

        // 5-turn expiration restores base speed and timeline rate (70 -> 60).
        for _ in 0..4 {
            battle.process_poison_turn(0).unwrap();
            assert_eq!(battle.actor(0).unwrap().effective_speed(), 10);
        }
        battle.process_poison_turn(0).unwrap();
        assert_eq!(battle.actor(0).unwrap().effective_speed(), 8);
        assert_eq!(battle.timeline().meter(0).unwrap().ready_rate, 60);
        assert_eq!(battle.actor(0).unwrap().effective_attack(), 100);
    }

    #[test]
    fn barrier_conditions_apply_enforce_and_expire_with_native_turn_counts() {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let make_barrier = |id, cond_idx| {
            let mut def = MagicDefinition {
                id,
                name: format!("Barrier{id}"),
                kind: 1,
                elements: [false, false, false, false, true],
                mp_cost: 5,
                target_mode: 1,
                usable_by: [true; 5],
                prerequisite: -1,
                allow_moving_target: true,
                ..Default::default()
            };
            def.conditions[cond_idx] = 1;
            def
        };
        let data = Rc::new(test_data_with_magic(&[
            make_barrier(601, 19), // reflect (condition 20): 3 turns party, 5 turns enemy
            make_barrier(602, 20), // physical_barrier (condition 21): 4 turns
            make_barrier(603, 21), // magic_barrier (condition 22): 4 turns
        ]));

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                mp: 100,
                attack: 100,
                defense: 50,
                speed: 8,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 0,
                mp: 100,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 300,
                attack: 100,
                defense: 50,
                speed: 8,
                ..Default::default()
            },
            Resources {
                hp: 300,
                qi: 0,
                mp: 0,
            },
        ));
        let mut magic_state = MagicState::default();
        for id in [601, 602, 603] {
            magic_state.learn(0, id, &data);
        }
        let mut battle =
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic_state);

        // Native 0x4f3eaf..0x4f3ecf: states 14..=23 (including barriers 20..=22) are
        // mutually exclusive on a single actor, so each barrier clears the previous one.
        // Reflect lasts 3 turns on party (`0x4f4315`), physical/magic barriers last 4 turns.
        battle
            .resolve_player_spell(0, 601, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().barrier_remaining, [3, 0, 0]);
        assert!(battle.actor(0).unwrap().reflect);
        assert!(!battle.actor(0).unwrap().physical_barrier);
        assert!(!battle.actor(0).unwrap().magic_barrier);

        for _ in 0..3 {
            battle.process_poison_turn(0).unwrap();
        }
        assert!(!battle.actor(0).unwrap().reflect);

        battle
            .resolve_player_spell(0, 602, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().barrier_remaining, [0, 4, 0]);
        assert!(battle.actor(0).unwrap().physical_barrier);

        // Applying magic_barrier clears physical_barrier (`0x4f3eaf`) and sets 4 turns.
        battle
            .resolve_player_spell(0, 603, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().barrier_remaining, [0, 0, 4]);
        assert!(!battle.actor(0).unwrap().physical_barrier);
        assert!(battle.actor(0).unwrap().magic_barrier);

        // Enemy reflect lasts 5 turns (0x4f4315).
        battle
            .actor_mut_for_test(5)
            .unwrap()
            .set_barrier_condition(5, 0, true);
        assert_eq!(battle.actor(5).unwrap().barrier_remaining[0], 5);

        // After 3 party turns: magic_barrier still has 1 turn left.
        for _ in 0..3 {
            battle.process_poison_turn(0).unwrap();
        }
        assert!(battle.actor(0).unwrap().magic_barrier);

        // 4th turn expires magic_barrier.
        battle.process_poison_turn(0).unwrap();
        assert!(!battle.actor(0).unwrap().magic_barrier);

        // Enemy reflect survives 4 turns and expires on the 5th.
        for _ in 0..4 {
            battle.process_poison_turn(5).unwrap();
            assert!(battle.actor(5).unwrap().reflect);
        }
        battle.process_poison_turn(5).unwrap();
        assert!(!battle.actor(5).unwrap().reflect);
    }

    #[test]
    fn combat_item_selection_and_resolution_match_native_formulas() {
        use crate::openpal3::{
            loaders::stats::test_data_with_items, states::inventory::InventoryState,
        };
        use fileformats::pal3::gdb::ItemDefinition;

        let mut heal_hp = ItemDefinition {
            id: 6101,
            name: "止血草".into(),
            category: 1,
            use_scope: 1,
            use_context: 1,
            ..Default::default()
        };
        heal_hp.amounts[0] = 50; // +50 flat HP
        heal_hp.conditions[0] = 2; // cure wind poison

        let mut mp_herb = ItemDefinition {
            id: 6102,
            name: "鼠儿果".into(),
            category: 1,
            use_scope: 1,
            use_context: 1,
            ..Default::default()
        };
        mp_herb.modes[2] = 1; // percent MP
        mp_herb.amounts[2] = 50; // +50% MP

        let mut bomb = ItemDefinition {
            id: 6201,
            name: "霹雳堂暗器".into(),
            category: 2,
            use_scope: 4, // group enemy
            use_context: 1,
            ..Default::default()
        };
        bomb.amounts[0] = -80;

        let data = test_data_with_items(&[heal_hp, mp_herb, bomb]);
        let mut inventory = InventoryState::default();
        inventory.add_stack(6101, 2);
        inventory.add_stack(6102, 1);
        inventory.add_stack(6201, 1);

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 20,
                mp: 90,
            },
        ));
        actors[1] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 180,
                qi: 10,
                mp: 30,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 150,
                ..Default::default()
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 0,
            },
        ));
        actors[6] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 150,
                ..Default::default()
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 0,
            },
        ));
        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        battle
            .actor_mut_for_test(1)
            .unwrap()
            .poison
            .set(0, true, false, false);

        // Item ally default: MP-only item picks slot 1 (30% MP < 90% MP); poison cure picks poisoned slot 1.
        let eligible = [
            true, true, false, false, false, false, false, false, false, false, false,
        ];
        assert_eq!(
            crate::openpal3::combat::target_selection::item_ally_default(
                &battle, eligible, [false; 5], true
            ),
            Some(1)
        );
        assert_eq!(
            crate::openpal3::combat::target_selection::item_ally_default(
                &battle,
                eligible,
                [true, false, false, false, false],
                false
            ),
            Some(1)
        );

        // Recovery item heals +50 HP, cures wind poison, consumes 1 from inventory.
        let rep = battle
            .resolve_player_item(0, 6101, SpellTargets::Single(1), &mut inventory, &data)
            .unwrap();
        assert_eq!(rep.targets[0].hp_change, 20); // 180 -> 200 capped
        assert!(rep.targets[0].poison_changed);
        assert!(!battle.actor(1).unwrap().poison.active[0]);
        assert_eq!(inventory.quantity(6101), 1);

        // Percent MP item restores 50% of 100 = +50 MP (30 -> 80) and consumes last stack.
        let rep = battle
            .resolve_player_item(0, 6102, SpellTargets::Single(1), &mut inventory, &data)
            .unwrap();
        assert_eq!(rep.targets[0].mp_change, 50);
        assert_eq!(battle.actor(1).unwrap().vitals.current.mp, 80);
        assert_eq!(inventory.quantity(6102), 0);
        assert_eq!(
            battle.resolve_player_item(0, 6102, SpellTargets::Single(1), &mut inventory, &data),
            Err(SpellError::NotOwned)
        );

        // Attack group item damages both enemies (-80 HP each).
        let mut mask = [false; ACTOR_SLOTS];
        mask[5] = true;
        mask[6] = true;
        let rep = battle
            .resolve_player_item(0, 6201, SpellTargets::Group(mask), &mut inventory, &data)
            .unwrap();
        assert_eq!(rep.targets.len(), 2);
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 70);
        assert_eq!(battle.actor(6).unwrap().vitals.current.hp, 70);
        assert_eq!(inventory.quantity(6201), 0);
    }

    #[test]
    fn item_list_to_command_execution_and_cancel_roundtrip() {
        use crate::openpal3::{
            loaders::stats::test_data_with_items, states::inventory::InventoryState,
        };
        use fileformats::pal3::gdb::ItemDefinition;

        let mut heal = ItemDefinition {
            id: 6301,
            name: "止血草".into(),
            category: 1,
            use_kind: 0,
            use_scope: 1,
            use_context: 1,
            ..Default::default()
        };
        heal.amounts[0] = 60;

        let gated = ItemDefinition {
            id: 6302,
            name: "特殊物品".into(),
            category: 1,
            use_kind: 24,
            use_scope: 1,
            use_context: 1,
            ..Default::default()
        };

        let data = Rc::new(test_data_with_items(&[heal, gated]));
        let mut inventory = InventoryState::default();
        inventory.add_stack(6301, 2);
        inventory.add_stack(6302, 1);

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 0,
                mp: 100,
            },
        ));
        actors[1] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 100,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 150,
                qi: 0,
                mp: 0,
                ..Default::default()
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 0,
            },
        ));
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        let mut commands = BattleCommands::new(battle);

        let mut ui = BattleUi::default();
        ui.spell_data = Some(Rc::clone(&data));
        ui.set_inventory(inventory.clone());
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_item(&commands));

        // Gated special item cannot enter target selection.
        assert!(!ui.begin_item(&commands, 6302));
        assert!(ui.selecting_item);

        // Executable recovery item enters target selection with lowest-HP ally (slot 1) defaulted.
        assert!(ui.begin_item(&commands, 6301));
        assert!(ui.selecting_target);
        assert_eq!(ui.target, Some(1));

        // Back/cancel returns from target selection directly to CBItemList.
        ui.back();
        assert!(!ui.selecting_target);
        assert!(ui.selecting_item);

        // Re-select, confirm target, queue via apply_pending, and resolve via BattleCommands.
        assert!(ui.begin_item(&commands, 6301));
        assert!(ui.choose_target(&commands, 1));
        let action_id = ui.apply_pending(&mut commands).unwrap().unwrap();
        let report = commands
            .resolve_player_item_command(action_id, &mut inventory, &data)
            .unwrap();
        assert_eq!(report.targets[0].hp_change, 60);
        assert_eq!(commands.battle().actor(1).unwrap().vitals.current.hp, 160);
        assert_eq!(inventory.quantity(6301), 1);
    }

    #[test]
    fn skill_list_to_command_execution_and_cancel_roundtrip() {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let mut heal_skill = MagicDefinition {
            id: 4120,
            kind: 0,
            target_mode: 1,
            qi_cost: 20,
            prerequisite: -1,
            name: "润物无声".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        heal_skill.resource_amounts[0] = 25;

        let mut gated_money_skill = MagicDefinition {
            id: 0x1006,
            kind: 0,
            target_mode: 4,
            qi_cost: 10,
            prerequisite: 10,
            prerequisite_value: 100,
            name: "乾坤一掷".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        gated_money_skill.resource_amounts[0] = -80;

        let data = Rc::new(test_data_with_magic(&[heal_skill, gated_money_skill]));
        let mut magic = MagicState::default();
        magic.learn(0, 4120, &data);
        magic.learn(0, 0x1006, &data);

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 50,
                mp: 100,
            },
        ));
        actors[1] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 100,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 150,
                qi: 0,
                mp: 0,
                ..Default::default()
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 0,
            },
        ));
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
        let mut commands = BattleCommands::new(battle);

        let mut ui = BattleUi::default();
        ui.spell_data = Some(Rc::clone(&data));
        assert!(ui.select_source(&commands, 0));
        assert!(ui.open_skill(&commands));

        // Gated special money skill cannot enter target selection.
        assert!(!ui.begin_skill(&commands, 0x1006));
        assert!(ui.selecting_skill);

        // Executable single-ally skill enters target selection with lowest-HP ally (slot 1) defaulted.
        assert!(ui.begin_skill(&commands, 4120));
        assert!(ui.selecting_target);
        assert_eq!(ui.target, Some(1));

        // Back/cancel returns from target selection directly to CBSkillList.
        ui.back();
        assert!(!ui.selecting_target);
        assert!(ui.selecting_skill);

        // Re-select, confirm target, queue via apply_pending, and resolve via BattleCommands.
        assert!(ui.begin_skill(&commands, 4120));
        assert!(ui.choose_target(&commands, 1));
        let action_id = ui.apply_pending(&mut commands).unwrap().unwrap();
        let report = commands
            .resolve_player_skill_command(action_id, None, &data)
            .unwrap();
        assert_eq!(report.targets[0].hp_change, 50); // 25% of 200
        assert_eq!(commands.battle().actor(1).unwrap().vitals.current.hp, 150);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 30);
    }
}
