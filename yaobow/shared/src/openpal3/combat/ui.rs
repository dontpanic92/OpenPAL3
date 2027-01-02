use std::rc::Rc;

use crate::openpal3::loaders::stats::StatsData;
use radiance::{
    radiance::UiManager,
    ui::{
        ImmediateUi, ImmediateWindowOptions, UiGameFontSize, UiInspectionCollector, UiKey,
        UiMouseButton, UiRect, UiScreenId,
    },
};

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

pub(super) trait CombatUiRead {
    fn combat_display_size(&self) -> [f32; 2];
    fn combat_mouse_pos(&self) -> [f32; 2];
    fn combat_mouse_wheel(&self) -> f32;
    fn combat_framebuffer_scale(&self) -> [f32; 2];
    fn combat_want_capture_mouse(&self) -> bool;
    fn combat_any_mouse_down(&self) -> bool;
    fn combat_mouse_clicked(&self, button: UiMouseButton) -> bool;
    fn combat_mouse_down(&self, button: UiMouseButton) -> bool;
}

impl CombatUiRead for UiManager {
    fn combat_display_size(&self) -> [f32; 2] {
        self.frame_input().viewport.size
    }

    fn combat_mouse_pos(&self) -> [f32; 2] {
        let pointer = self.frame_input().pointer;
        [pointer.x, pointer.y]
    }

    fn combat_mouse_wheel(&self) -> f32 {
        self.frame_input().pointer.wheel
    }

    fn combat_framebuffer_scale(&self) -> [f32; 2] {
        self.frame_input().viewport.framebuffer_scale
    }

    fn combat_want_capture_mouse(&self) -> bool {
        self.want_capture_mouse()
    }

    fn combat_any_mouse_down(&self) -> bool {
        self.frame_input().pointer.down
    }

    fn combat_mouse_clicked(&self, button: UiMouseButton) -> bool {
        self.is_mouse_clicked(button)
    }

    fn combat_mouse_down(&self, button: UiMouseButton) -> bool {
        self.is_mouse_down(button)
    }
}

impl CombatUiRead for ImmediateUi<'_> {
    fn combat_display_size(&self) -> [f32; 2] {
        self.display_size()
    }

    fn combat_mouse_pos(&self) -> [f32; 2] {
        self.mouse_pos()
    }

    fn combat_mouse_wheel(&self) -> f32 {
        self.mouse_wheel()
    }

    fn combat_framebuffer_scale(&self) -> [f32; 2] {
        [1.0, 1.0]
    }

    fn combat_want_capture_mouse(&self) -> bool {
        self.is_window_hovered()
    }

    fn combat_any_mouse_down(&self) -> bool {
        self.is_mouse_button_down(UiMouseButton::Left)
            || self.is_mouse_button_down(UiMouseButton::Right)
    }

    fn combat_mouse_clicked(&self, button: UiMouseButton) -> bool {
        self.is_mouse_button_clicked(button)
    }

    fn combat_mouse_down(&self, button: UiMouseButton) -> bool {
        self.is_mouse_button_down(button)
    }
}

trait CombatImmediateExt {
    fn combat_button(&self, label: impl AsRef<str>) -> bool;
    fn combat_disabled_button(&self, disabled: bool, label: impl AsRef<str>) -> bool;
    fn combat_tooltip(&self, lines: &[String]);
}

impl CombatImmediateExt for ImmediateUi<'_> {
    fn combat_button(&self, label: impl AsRef<str>) -> bool {
        let label = label.as_ref();
        self.button(label, label)
    }

    fn combat_disabled_button(&self, disabled: bool, label: impl AsRef<str>) -> bool {
        self.with_disabled(disabled, || self.combat_button(label))
    }

    fn combat_tooltip(&self, lines: &[String]) {
        let lines: Vec<_> = lines.iter().filter(|line| !line.is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        let padding = [8.0, 6.0];
        let line_height = self.text_line_height();
        let width = lines
            .iter()
            .map(|line| self.calc_text_size(line)[0])
            .fold(0.0, f32::max)
            + padding[0] * 2.0;
        let height = line_height * lines.len() as f32 + padding[1] * 2.0;
        let display = self.display_size();
        let mouse = self.mouse_pos();
        let pos = [
            (mouse[0] + 16.0).min((display[0] - width).max(0.0)),
            (mouse[1] + 16.0).min((display[1] - height).max(0.0)),
        ];
        self.with_clip_rect([0.0, 0.0], display, false, || {
            self.draw_rect_filled(pos, [width, height], [0.05, 0.05, 0.05, 0.94]);
            self.draw_rect(pos, [width, height], [0.45, 0.45, 0.45, 1.0], 1.0);
            for (index, line) in lines.iter().enumerate() {
                self.draw_text_at(
                    [
                        pos[0] + padding[0],
                        pos[1] + padding[1] + index as f32 * line_height,
                    ],
                    [1.0, 1.0, 1.0, 1.0],
                    line,
                );
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pal3aQuickKey {
    /// Native PAL3A `0xc00964` (`Q` / `DIK_Q`, `role + 0x402`): Quick Defend.
    Defend,
    /// Native PAL3A `0xc00974` (`R` / `DIK_R`, `role + 0x400`): Repeat Last Command.
    Repeat,
    /// Native PAL3A `0xc00984` (`F` / `DIK_F`, `role + 0x401`): Quick Auto-Attack.
    AutoAttack,
}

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
    FiveWheelPetal {
        source: usize,
        slot: usize,
    },
    FiveWheelTransform {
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
    party_view: Option<super::ui_skin::PartyHudView>,
    pub(super) timeline: TimelineHud,
    timeline_track: Option<super::ui_skin::TimelineTrack>,
    five_spirit_hud: Option<super::ui_skin::FiveSpiritHud>,
    scene_label_views: [Option<super::ui_skin::SceneLabelView>; ACTOR_SLOTS],
    feedback_view: Option<super::ui_skin::FloatingFeedbackView>,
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
    spell_panel: Option<super::ui_skin::CombatListPanel>,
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
    combat_inspection_frame: u64,
    command_enabled: [bool; 9],
    flee_supported: bool,
    selecting_ai: bool,
    ai_toggles: [bool; 6],
    ai_snapshot: [bool; 6],
    ai_ok_pressed: bool,
    ai_selector: Option<super::ui_skin::AiSelector>,
    selecting_lineup: bool,
    lineup_drag_role: Option<usize>,
    lineup_drag_offset: [f32; 2],
    lineup_selected_role: Option<usize>,
    lineup_selector: Option<super::ui_skin::LineupSelector>,
    selecting_protect: bool,
    protect_choice: Option<usize>,
    protect_snapshot: Option<usize>,
    protect_ok_pressed: bool,
    protect_selector: Option<super::ui_skin::ProtectSelector>,
    selecting_skill: bool,
    skill_scroll: SpellScroll,
    skill_panel: Option<super::ui_skin::CombatListPanel>,
    skill_hover: Option<usize>,
    skill_description: String,
    inventory: Option<crate::openpal3::states::inventory::InventoryState>,
    selecting_item: bool,
    item_tab: usize,
    item_panel: Option<super::ui_skin::CombatListPanel>,
    item_scroll: [SpellScroll; 3],
    item_hover: [Option<usize>; 3],
    item_description: String,
    command_source: Option<usize>,
    target_frame: NativeTargetFrame,
    target_invalidated: bool,
    source_cancel_frames: Option<u8>,
    source_cancel_return_sound: bool,
    command_consumed: bool,
    spell_names: super::spell_name::SpellNameBanners,
    spell_banner_view: Option<super::ui_skin::SpellBannerView>,
    speech_bubble: Option<BattleSpeechBubble>,
    speech_bubble_view: Option<super::ui_skin::SpeechBubbleView>,
    imbibe_orbs: Option<super::ui_skin::ImbibeOverlay>,
    pal3a_quick_repeat: [bool; 5],
    pal3a_quick_attack: [bool; 5],
    pal3a_quick_defend: [bool; 5],
    pal3a_last_command: [Option<BattleUiCommand>; 5],
    cancel_all_ai_requested: bool,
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

    pub(super) fn show_speech_bubble(
        &mut self,
        text: impl Into<String>,
        anchor_ndc: [f32; 2],
        jitter_x: i32,
        duration: f32,
    ) {
        let text = text.into();
        self.speech_bubble_view
            .get_or_insert_with(super::ui_skin::SpeechBubbleView::new)
            .bind_message(&text);
        self.speech_bubble = Some(BattleSpeechBubble {
            text,
            anchor_ndc,
            jitter_x: jitter_x.clamp(0, 31),
            start_time: self.now,
            duration,
        });
    }

    /// Native PAL3 `0x4f7fc0` (`ShowCombatDialog`): scans party slots `0..5` in order
    /// with one `0..10` roll per ally and returns the first matching `[<Speaker>-CombatDialog]`
    /// entry (`Dying%d`, `%sHPLow%d`, `Poison%d`, `%sSleep%d`, `GPFull%d`).
    pub(super) fn select_combat_dialog<'a>(
        battle: &super::battle::BattleState,
        data: &'a StatsData,
        speaker: usize,
        mut roll_for_ally: impl FnMut(usize) -> usize,
    ) -> Option<&'a str> {
        if speaker >= 5
            || battle
                .actor(speaker)
                .is_none_or(|a| a.vitals.current.hp <= 0)
        {
            return None;
        }
        for ally in 0..5 {
            let idx = roll_for_ally(ally) % 10;
            let Some(actor) = battle.actor(ally) else {
                continue;
            };
            if actor.vitals.current.hp <= 0 {
                continue;
            }
            let Some(ally_name) = StatsData::combat_dialog_role_name(data.game(), ally) else {
                continue;
            };
            if ally == speaker {
                if actor.vitals.current.hp < actor.vitals.maximum.hp / 10
                    && let Some(text) = data.combat_dialog(speaker, &format!("Dying{idx}"))
                {
                    return Some(text);
                }
            } else if actor.vitals.current.hp < (actor.vitals.maximum.hp * 3) / 10
                && let Some(text) = data.combat_dialog(speaker, &format!("{ally_name}HPLow{idx}"))
            {
                return Some(text);
            }
            if actor.poison.active.iter().any(|&active| active)
                && let Some(text) = data.combat_dialog(speaker, &format!("Poison{idx}"))
            {
                return Some(text);
            }
            if (actor.sleep || actor.chaos || actor.double_damage)
                && let Some(text) = data.combat_dialog(speaker, &format!("{ally_name}Sleep{idx}"))
            {
                return Some(text);
            }
            if actor.vitals.current.qi == actor.vitals.maximum.qi
                && let Some(text) = data.combat_dialog(speaker, &format!("GPFull{idx}"))
            {
                return Some(text);
            }
        }
        None
    }

    pub(super) fn clear_speech_bubble(&mut self) {
        self.speech_bubble = None;
    }

    #[cfg(test)]
    pub(super) fn speech_bubble(&self) -> Option<&BattleSpeechBubble> {
        self.speech_bubble.as_ref()
    }

    pub(super) fn draw_speech_bubble(
        &mut self,
        ui: &UiManager,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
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
        let [width, height] = ui.combat_display_size();
        if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
            return;
        }
        let anchor_screen = [
            ((f64::from(bubble.anchor_ndc[0]) + 1.) * f64::from(width) * 0.5) as f32,
            ((1. - f64::from(bubble.anchor_ndc[1])) * f64::from(height) * 0.5) as f32,
        ];
        if let Some(skin) = &self.skin {
            skin.dialog_bubble(
                ui,
                anchor_screen,
                bubble.jitter_x,
                &bubble.text,
                alpha,
                self.speech_bubble_view.as_ref().unwrap(),
                inspection,
            );
        }
    }

    /// Native PAL3A `0x4f2c44..0x4f2de4`: spawns flying `ImbibeNimbus0..4.tga` orbs from
    /// 800×600 screen coordinates `start` for enemy `elements = [Water, Fire, Wind, Thunder, Earth]`.
    pub(super) fn spawn_imbibe_orbs(&mut self, start: [f32; 2], elements: [i32; 5]) {
        const ELEMENT_TO_WHEEL_SLOT: [usize; 5] = [0, 1, 3, 2, 4];
        let mut orb_index = 0usize;
        for (elem_idx, &count) in elements.iter().enumerate() {
            let slot = ELEMENT_TO_WHEEL_SLOT[elem_idx];
            for _ in 0..count.max(0) {
                self.imbibe_orbs
                    .get_or_insert_with(super::ui_skin::ImbibeOverlay::new)
                    .push(super::ui_skin::ImbibeOrb::spawn(slot, start, orb_index));
                orb_index += 1;
            }
        }
    }

    pub(super) fn update_imbibe_orbs(&mut self, delta_sec: f32) {
        if let Some(orbs) = &mut self.imbibe_orbs {
            orbs.advance(delta_sec);
        }
    }

    pub(super) fn draw_imbibe_orbs(
        &mut self,
        ui: &UiManager,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if let (Some(skin), Some(orbs)) = (&self.skin, &mut self.imbibe_orbs) {
            skin.draw_imbibe_orbs(ui, orbs, inspection);
        }
    }

    pub(super) fn draw_feedbacks(
        &mut self,
        ui: &UiManager,
        draws: &[super::resource_feedback::FloatingFeedback],
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if draws.is_empty() {
            return;
        }
        self.feedback_view
            .get_or_insert_with(super::ui_skin::FloatingFeedbackView::new)
            .draw(ui, draws, inspection);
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

    pub(super) fn draw_spell_names(
        &mut self,
        ui: &UiManager,
        data: Option<&StatsData>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let captions = self.spell_names.visible_captions();
        if let Some(skin) = &self.skin {
            skin.spell_name_captions(
                ui,
                &captions,
                self.spell_banner_view.as_mut().unwrap(),
                inspection,
            );
            return;
        }
        if captions.iter().all(Option::is_none) {
            return;
        }
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        ui.with_immediate_window(
            "Experimental combat spell names",
            ImmediateWindowOptions {
                position: Some([
                    (width - 800. * scale) / 2. + 300. * scale,
                    (height - 600. * scale) / 2. + 30. * scale,
                ]),
                size: Some([200. * scale, 60. * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                scroll_bar: false,
                no_focus_on_appearing: true,
                no_inputs: true,
                ..Default::default()
            },
            |imm| {
                for caption in captions.iter().flatten() {
                    match caption {
                        super::spell_name::BannerCaption::Spell(spell) => {
                            if let Some(definition) = data.and_then(|d| d.magic(*spell)) {
                                imm.text(&definition.name);
                            }
                        }
                        super::spell_name::BannerCaption::Text(text) if !text.is_empty() => {
                            imm.text(text);
                        }
                        _ => {}
                    }
                }
            },
        );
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
        self.party_view = Some(super::ui_skin::PartyHudView::new(commands.battle().game()));
        self.spell_banner_view = Some(super::ui_skin::SpellBannerView::new(
            commands.battle().game(),
        ));
        self.models.clone_from(models);
        self.timeline = TimelineHud::default();
        self.timeline_track = None;
        self.five_spirit_hud = None;
        self.scene_label_views = Default::default();
        self.now = 0.;
        self.command_source = None;
        self.skin = Some(skin);
        self.spell_panel = None;
        self.skill_panel = None;
        self.item_panel = None;
        self.ai_selector = None;
        self.lineup_selector = None;
        self.protect_selector = None;
        Ok(())
    }

    /// Updates a combatant's model tag used for timeline markers and boss-label
    /// concealment after runtime enemy summons (`7378`/`7395`) or boss transforms (`738 -> 739`).
    pub(super) fn set_slot_model(&mut self, slot: usize, model: String) {
        if let Some(entry) = self.models.get_mut(slot) {
            *entry = model;
        }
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

    pub(super) fn is_selecting_lineup(&self) -> bool {
        self.selecting_lineup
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
            | BattleUiCommand::FiveWheelPetal { .. }
            | BattleUiCommand::FiveWheelTransform { .. }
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
                let can_revive = spell_selection::spell_can_revive(definition);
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
                let allow_invulnerable =
                    spell_selection::allows_invulnerable_target(commands.battle(), skill);
                return match self.target.and_then(|anchor| {
                    spell_selection::targets_with_options(
                        commands.battle(),
                        definition.target_mode,
                        anchor,
                        can_revive,
                        allow_invulnerable,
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

    /// Native `0x4fd570..0x4fd5ab`: during single-target picking (not group/all
    /// target modes), returns `(source, target)` so the host rotates `source`
    /// toward `target` via `Role::FaceTo` (`0x50a2b0`) whenever `source` is idle.
    pub(super) fn single_target_face_pair(
        &self,
        commands: &BattleCommands,
    ) -> Option<(usize, usize)> {
        if !self.selecting_target
            || self.pending.is_some()
            || self.source_cancel_frames.is_some()
            || matches!(
                self.target_frame,
                NativeTargetFrame::SpellQueued
                    | NativeTargetFrame::Opening
                    | NativeTargetFrame::Completed(_)
            )
        {
            return None;
        }
        let source = self.source?;
        let anchor = self.target?;
        let target = if let Some(spell) = self.spell {
            let def = self.spell_data.as_ref()?.magic(spell)?;
            let can_revive = spell_selection::spell_can_revive(def);
            match spell_selection::targets_with_revive(
                commands.battle(),
                def.target_mode,
                anchor,
                can_revive,
            ) {
                Some(SpellTargets::Single(target)) => target,
                _ => return None,
            }
        } else if let Some(item) = self.item {
            let def = self.spell_data.as_ref()?.item(item)?;
            let can_revive = def.category == 1 && def.conditions[24] == 2;
            match spell_selection::targets_with_revive(
                commands.battle(),
                def.use_scope,
                anchor,
                can_revive,
            ) {
                Some(SpellTargets::Single(target)) => target,
                _ => return None,
            }
        } else if let Some(skill) = self.skill {
            let def = self.spell_data.as_ref()?.magic(skill)?;
            let can_revive = matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2;
            let allow_invulnerable =
                spell_selection::allows_invulnerable_target(commands.battle(), skill);
            match spell_selection::targets_with_options(
                commands.battle(),
                def.target_mode,
                anchor,
                can_revive,
                allow_invulnerable,
            ) {
                Some(SpellTargets::Single(target)) => target,
                _ => return None,
            }
        } else {
            Self::validate_attack_selection(commands, source, anchor).ok()?;
            anchor
        };
        Some((source, target))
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
                        | BattleUiCommand::FiveWheelPetal { source, .. }
                        | BattleUiCommand::FiveWheelTransform { source }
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
        let force_name = slot == 10 && commands.battle().must_fail();
        let text = super::target_label::text(
            actor.vitals.current.hp,
            actor.vitals.maximum.hp,
            concealed,
            force_name,
            name,
        )?;
        let mut anchor = anchor;
        // Native PAL3A (0x4fdc8d..0x4fdcb5): transformed slot 0 lifts target label Y by +16.
        if commands.battle().game() == crate::GameType::PAL3A && slot == 0 && actor.transformed {
            anchor.y += 16.;
        }
        let position = super::target_label::position(camera, size, anchor, slot, self.now, &text)?;
        Some((text, position))
    }

    pub(super) fn draw_scene_label(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        camera: &radiance::scene::Camera,
        slot: usize,
        anchor: radiance::math::Vec3,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if let Some((text, position)) =
            self.scene_label(commands, camera, ui.combat_display_size(), slot, anchor)
        {
            let view = self.scene_label_views[slot]
                .get_or_insert_with(super::ui_skin::SceneLabelView::new);
            let enemy = if slot >= 5 {
                commands.battle().actor(slot)
            } else {
                None
            };
            self.skin
                .as_ref()
                .unwrap()
                .scene_label(ui, slot, &text, position, enemy, view, inspection);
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
        self.skill_scroll = Default::default();
        self.item_scroll = Default::default();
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
            self.skill_scroll = Default::default();
            self.item_scroll = Default::default();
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
            self.close_lineup();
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
        if commands.battle().actor(target).unwrap().vitals.invulnerable
            || !commands.battle().can_attack_back_role(source, target)
        {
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
            let can_revive = spell_selection::spell_can_revive(def);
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
            let allow_invulnerable =
                spell_selection::allows_invulnerable_target(commands.battle(), skill);
            spell_selection::eligible_for_mode_with_options(
                commands.battle(),
                def.target_mode,
                can_revive,
                allow_invulnerable,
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
                let can_revive = spell_selection::spell_can_revive(def);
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
            let allow_invulnerable =
                spell_selection::allows_invulnerable_target(commands.battle(), skill);
            if matches!(def.target_mode, 1 | 2) {
                let single = def.target_mode == 1;
                let can_revive = def.conditions[24] == 2;
                let cures_poison = std::array::from_fn(|index| def.conditions[index] == 2);
                super::target_selection::ally_default_with_revive(
                    commands.battle(),
                    if single {
                        spell_selection::eligible_for_mode_with_options(
                            commands.battle(),
                            def.target_mode,
                            can_revive,
                            allow_invulnerable,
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
                        spell_selection::eligible_for_mode_with_options(
                            commands.battle(),
                            def.target_mode,
                            false,
                            allow_invulnerable,
                        )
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
                spell_selection::spell_can_revive(def),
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
            let allow_invulnerable =
                spell_selection::allows_invulnerable_target(commands.battle(), skill);
            spell_selection::targets_with_options(
                commands.battle(),
                def.target_mode,
                target,
                matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2,
                allow_invulnerable,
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
            || commands.battle().actor(source).is_some_and(|actor| {
                actor.native_condition(15).unwrap_or(false) || (source == 0 && actor.transformed)
            })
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
        let game = commands.battle().game();
        let spell_layout = super::spell_scroll::ScrollLayout::for_list(
            game,
            spell_selection::list_for_game(game),
            30,
        );
        self.spell_scroll = std::array::from_fn(|tab| {
            super::spell_scroll::SpellScroll::new_with_layout(spell_layout, groups[tab].len(), 0)
        });
        self.spell_first = Default::default();
        self.spell_hover = Default::default();
        if let Some(disabled) = commands.battle().disabled_spell_tab()
            && self.spell_tabs[source] == disabled
        {
            self.spell_tabs[source] = super::battle::BattleState::next_enabled_spell_tab(disabled);
        }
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
        let can_revive = spell_selection::spell_can_revive(definition);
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
        let allow_invulnerable =
            spell_selection::allows_invulnerable_target(commands.battle(), skill);
        let anchor = spell_selection::eligible_for_mode_with_options(
            commands.battle(),
            definition.target_mode,
            can_revive,
            allow_invulnerable,
        )
        .into_iter()
        .position(|eligible| eligible)
        .ok_or(CommandError::Spell(SpellError::InvalidTarget))?;
        let targets = spell_selection::targets_with_options(
            commands.battle(),
            definition.target_mode,
            anchor,
            can_revive,
            allow_invulnerable,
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
            spell_selection::spell_can_revive(def),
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
            spell_selection::spell_can_revive(def),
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
        if self.pending.is_some()
            || (source == 2
                && commands
                    .battle()
                    .actor(source)
                    .is_some_and(|actor| actor.transformed))
            || Self::attack_targets(commands, source).is_empty()
        {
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

    /// Native PAL3A `CCBStage::HandleKeyFriend` (`0x4ee989`) / `HandleKeyEnemy` (`0x4eea29`)
    /// + `SelectRelativeRole` (`0x4ee8ac`): on Tab (`0xc008c4`), decrements the active target
    /// slot wrapping `0..ACTOR_SLOTS` until it hits an eligible target.
    pub fn cycle_target_keyboard(&mut self, commands: &BattleCommands) -> Option<usize> {
        if !self.selecting_target || self.pending.is_some() {
            return None;
        }
        let eligible = self.selection_targets(commands);
        if eligible.is_empty() {
            return None;
        }
        let start = self.target.unwrap_or(0);
        let mut slot = start;
        for _ in 0..ACTOR_SLOTS {
            slot = if slot == 0 { ACTOR_SLOTS - 1 } else { slot - 1 };
            if eligible.contains(&slot) {
                self.target = Some(slot);
                return Some(slot);
            }
        }
        None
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
                spell_selection::spell_can_revive(def),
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
            let allow_invulnerable =
                spell_selection::allows_invulnerable_target(commands.battle(), skill);
            let Some(targets) = spell_selection::targets_with_options(
                commands.battle(),
                def.target_mode,
                target,
                matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2,
                allow_invulnerable,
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

    fn clear_open_submenus(&mut self) {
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
        self.spell_description.clear();
    }

    /// Native PAL3A `0x507bfd` (`0x220..=0x224`): spend a full Five-Spirit Wheel petal
    /// (`stage == 3`) for untransformed Nan Gonghuang (`slot 0`).
    pub fn choose_five_wheel_petal(&mut self, commands: &BattleCommands, slot: usize) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || !commands.battle().can_use_five_wheel(source)
            || commands.battle().five_wheel_stage(slot) < 3
        {
            return false;
        }
        self.clear_open_submenus();
        self.target_frame = NativeTargetFrame::Detached;
        self.pending = Some(BattleUiCommand::FiveWheelPetal { source, slot });
        true
    }

    /// Native PAL3A `0x507c2c` (`0x225`): activate Five-Spirit Wheel Transform (`bs`)
    /// for untransformed Nan Gonghuang (`slot 0`) when `transform_level > 0`.
    pub fn choose_five_wheel_transform(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || !commands.battle().can_use_five_wheel(source)
            || commands.battle().five_wheel_transform_level() == 0
        {
            return false;
        }
        self.clear_open_submenus();
        self.target_frame = NativeTargetFrame::Detached;
        self.pending = Some(BattleUiCommand::FiveWheelTransform { source });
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
        if matches!(source, 0 | 2) && actor.transformed {
            return false;
        }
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
        if !commands.battle().can_role_move(role) || actor.formation == formation {
            return false;
        }
        if commands.battle().has_unmovable_role_in_lineup(formation) {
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
        // PAL3 0x4de6bd/0x4de8aa releases the hold and removes the
        // selector task without spending its ready meter.
        self.source = None;
        self.command_source = None;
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
            || !commands.battle().protect_heroine_slots().contains(&role)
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

    /// Native 0x4dc25f..0x4dc2bb: `0x10d` (`control/mj`) is visible only in PAL3 for slot 0
    /// (Jingtian) when `magic_sword` is equipped and `magic_sword_charge.charge > 199.9f` (`0x56fc58`).
    /// PAL3A (`0x4cfa4e`) has no Magic Sword command-wheel button.
    pub(super) fn magic_sword_button_visible(commands: &BattleCommands, source: usize) -> bool {
        commands.battle().game() == crate::GameType::PAL3
            && source == 0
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
        let Some(source) = self.source else {
            return false;
        };
        if self.source_cancel_frames.is_some()
            || self.pending.is_some()
            || self.spell_data.is_none()
            || commands.battle().party_magic().is_none()
            || (matches!(source, 0 | 2)
                && commands
                    .battle()
                    .actor(source)
                    .is_some_and(|actor| actor.transformed))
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
        self.skill_scroll = Default::default();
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
        self.skill_scroll = Default::default();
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
            || commands.battle().actor(source).is_some_and(|actor| {
                actor.native_condition(16).unwrap_or(false)
                    || (matches!(source, 0 | 2) && actor.transformed)
            })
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
        self.item_scroll = Default::default();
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
        if self.take_cancel_all_ai_request() {
            commands.cancel_all_party_ai();
        }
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
            | BattleUiCommand::FiveWheelPetal { source, .. }
            | BattleUiCommand::FiveWheelTransform { source }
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
            BattleUiCommand::FiveWheelPetal { source, slot } => {
                commands
                    .battle_mut()
                    .activate_five_wheel_petal(source, slot);
                return Ok(None);
            }
            BattleUiCommand::FiveWheelTransform { source } => {
                commands.battle_mut().activate_five_wheel_transform(source);
                return Ok(None);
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

    /// Native `F5` (`PAL3 0x513215`, `PAL3A 0x506b68`): request clearing Party AI
    /// (`enabled/attack/magic/skill/item`) for all active party actors (`0..5`).
    pub fn request_cancel_all_ai(&mut self) {
        self.cancel_all_ai_requested = true;
    }

    pub fn take_cancel_all_ai_request(&mut self) -> bool {
        std::mem::take(&mut self.cancel_all_ai_requested)
    }

    /// Functional host controls; native atlas composition is a separate layer.
    /// Native `PAL3 0x513297..0x513328` (`R`/`F`) and `PAL3A 0x506be3..0x506cb5` (`Q`/`R`/`F`):
    /// arm quick-repeat (`R`), quick-auto-attack (`F`), or PAL3A-only quick-defend (`Q`)
    /// for all active party actors (`0..5`).
    pub fn trigger_pal3a_quick_key(&mut self, commands: &BattleCommands, key: Pal3aQuickKey) {
        let is_pal3a = commands.battle().game() == crate::GameType::PAL3A;
        if !is_pal3a && key == Pal3aQuickKey::Defend {
            return;
        }
        for slot in 0..5 {
            let active = commands
                .battle()
                .actor(slot)
                .is_some_and(|actor| actor.vitals.enabled);
            if !active {
                continue;
            }
            match key {
                Pal3aQuickKey::Repeat => {
                    self.pal3a_quick_repeat[slot] = true;
                    self.pal3a_quick_attack[slot] = false;
                }
                Pal3aQuickKey::AutoAttack => {
                    self.pal3a_quick_attack[slot] = true;
                    self.pal3a_quick_repeat[slot] = false;
                }
                Pal3aQuickKey::Defend => {
                    self.pal3a_quick_defend[slot] = true;
                    self.pal3a_quick_repeat[slot] = false;
                }
            }
        }
    }

    pub fn has_pal3a_quick_command(&self, slot: usize) -> bool {
        slot < 5
            && (self.pal3a_quick_attack[slot]
                || self.pal3a_quick_defend[slot]
                || self.pal3a_quick_repeat[slot])
    }

    /// Saves the last accepted battle command for party `slot` (`PAL3A [ebx + slot*0x34 + 0x16098]`).
    pub fn record_pal3a_last_command(&mut self, command: &BattleUiCommand) {
        let source = match *command {
            BattleUiCommand::Attack { source, .. }
            | BattleUiCommand::Defend { source }
            | BattleUiCommand::Flee { source }
            | BattleUiCommand::Spell { source, .. }
            | BattleUiCommand::Skill { source, .. }
            | BattleUiCommand::Item { source, .. } => source,
            _ => return,
        };
        if source < 5 {
            self.pal3a_last_command[source] = Some(*command);
        }
    }

    /// Native PAL3A `0x4cc920`: picks the alive, reachable enemy (`5..ACTOR_SLOTS`)
    /// with strictly lowest `hp / max_hp` (initial sentinel `1.1f`).
    fn pal3a_quick_attack_target(commands: &BattleCommands, source: usize) -> Option<usize> {
        let battle = commands.battle();
        let mut best_slot = None;
        let mut best_ratio = 1.1_f32;
        for slot in 5..ACTOR_SLOTS {
            let Some(enemy) = battle.actor(slot) else {
                continue;
            };
            if !enemy.vitals.enabled || enemy.vitals.removed || enemy.vitals.current.hp <= 0 {
                continue;
            }
            if Self::validate_attack_selection(commands, source, slot).is_err() {
                continue;
            }
            let max_hp = enemy.vitals.maximum.hp.max(1);
            let ratio = enemy.vitals.current.hp as f32 / max_hp as f32;
            if ratio < best_ratio {
                best_ratio = ratio;
                best_slot = Some(slot);
            }
        }
        best_slot
    }

    /// Native `PAL3 0x513999..0x513a31` and `PAL3A 0x507440..0x507610` + `0x4cc920` + `0x4ccad0`:
    /// consumes armed quick-attack (`F`), PAL3A-only quick-defend (`Q`), or quick-repeat (`R`)
    /// for party `slot` in native priority order.
    pub fn take_pal3a_quick_command(
        &mut self,
        commands: &BattleCommands,
        slot: usize,
    ) -> Option<BattleUiCommand> {
        if slot >= 5 {
            return None;
        }
        let is_pal3a = commands.battle().game() == crate::GameType::PAL3A;
        let actor = commands.battle().actor(slot)?;
        if !actor.vitals.enabled || actor.vitals.removed || actor.vitals.current.hp <= 0 {
            return None;
        }

        // 1. Quick Auto-Attack (`PAL3 +0x36d`, `PAL3A +0x401`)
        if self.pal3a_quick_attack[slot] {
            if is_pal3a && slot == 2 && actor.transformed {
                self.pal3a_quick_attack[slot] = false;
                self.pal3a_quick_repeat[slot] = false;
                return None;
            }
            self.pal3a_quick_attack[slot] = false;
            if let Some(target) = Self::pal3a_quick_attack_target(commands, slot) {
                return Some(BattleUiCommand::Attack {
                    source: slot,
                    target,
                });
            }
        }

        // 2. Quick Defend (`PAL3A +0x402`, `0x5074d0..0x507572`; PAL3A-only)
        if is_pal3a && self.pal3a_quick_defend[slot] {
            self.pal3a_quick_defend[slot] = false;
            // Native `0x5074f0`: `HasState(slot, 0x10)` (`item_sealed`) blocks Quick Defend.
            if !actor.item_sealed {
                return Some(BattleUiCommand::Defend { source: slot });
            }
        }

        // 3. Quick Repeat (`PAL3 +0x36c` clears all 5 slots at `0x5139f1`/`0x513a19`;
        //    `PAL3A +0x400` clears only `slot` at `0x5075d6`)
        if self.pal3a_quick_repeat[slot] {
            if is_pal3a {
                self.pal3a_quick_repeat[slot] = false;
                self.pal3a_quick_attack[slot] = false;
            } else {
                self.pal3a_quick_repeat = [false; 5];
            }
            let last = self.pal3a_last_command[slot];
            // Native `PAL3A 0x50724c`: transformed slot 2 only allows Spell or Defend.
            if is_pal3a
                && slot == 2
                && actor.transformed
                && !matches!(
                    last,
                    Some(BattleUiCommand::Spell { .. } | BattleUiCommand::Defend { .. })
                )
            {
                return None;
            }
            // Native `PAL3A 0x5072ad`: transformed slot 0 forbids Skill, Spell, and Item.
            if is_pal3a
                && slot == 0
                && actor.transformed
                && matches!(
                    last,
                    Some(
                        BattleUiCommand::Skill { .. }
                            | BattleUiCommand::Spell { .. }
                            | BattleUiCommand::Item { .. }
                    )
                )
            {
                return None;
            }

            if let Some(cmd) = last {
                match cmd {
                    BattleUiCommand::Defend { .. } => {
                        return Some(BattleUiCommand::Defend { source: slot });
                    }
                    BattleUiCommand::Flee { .. } => {
                        return Some(BattleUiCommand::Flee { source: slot });
                    }
                    BattleUiCommand::Attack { target, .. } => {
                        if Self::validate_attack_selection(commands, slot, target).is_ok() {
                            return Some(BattleUiCommand::Attack {
                                source: slot,
                                target,
                            });
                        }
                    }
                    BattleUiCommand::Spell { spell, targets, .. } => {
                        if let Some(data) = self.spell_data.as_ref() {
                            if Self::validate_spell_selection(commands, slot, spell, targets, data)
                                .is_ok()
                            {
                                return Some(BattleUiCommand::Spell {
                                    source: slot,
                                    spell,
                                    targets,
                                });
                            }
                        }
                    }
                    BattleUiCommand::Skill { skill, targets, .. } => {
                        if let Some(data) = self.spell_data.as_ref() {
                            if commands
                                .battle()
                                .validate_player_skill(
                                    slot,
                                    skill,
                                    targets,
                                    self.inventory.as_ref(),
                                    data,
                                )
                                .is_ok()
                            {
                                return Some(BattleUiCommand::Skill {
                                    source: slot,
                                    skill,
                                    targets,
                                });
                            }
                        }
                    }
                    BattleUiCommand::Item { item, targets, .. } => {
                        if let (Some(data), Some(inv)) =
                            (self.spell_data.as_ref(), self.inventory.as_ref())
                        {
                            if commands
                                .battle()
                                .validate_player_item(slot, item, targets, inv, data)
                                .is_ok()
                            {
                                return Some(BattleUiCommand::Item {
                                    source: slot,
                                    item,
                                    targets,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Fallback to lowest-HP-ratio basic attack (`0x507605`/`0x4ccb56` -> `0x4cc920(slot, 0)`),
            // except transformed slot 2 which cannot basic-attack.
            if !(slot == 2 && actor.transformed) {
                if let Some(target) = Self::pal3a_quick_attack_target(commands, slot) {
                    return Some(BattleUiCommand::Attack {
                        source: slot,
                        target,
                    });
                }
            }
        }
        None
    }

    pub fn draw(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
    ) {
        self.draw_with_actor_idle(ui, commands, names, [true; ACTOR_SLOTS], true, None);
    }

    pub(super) fn draw_with_actor_idle(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        defend_supported: bool,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
    ) -> bool {
        let (cancelled, inspection) = self.draw_with_hud_inspection(
            ui,
            commands,
            names,
            actor_idle,
            defend_supported,
            scene_hits,
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
        cancelled
    }

    pub(super) fn draw_with_hud_inspection(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        defend_supported: bool,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
    ) -> (bool, Option<UiInspectionCollector>) {
        let cancelling = self.source_cancel_frames.is_some();
        let mut hud_inspection = if self.skin.is_some() {
            self.begin_combat_inspection(ui, UiScreenId(11))
        } else {
            None
        };
        if let Some(inspection) = &mut hud_inspection {
            // World HUD overlays are submitted after controls, but paint on the background draw list.
            inspection.ensure_layer(
                super::ui_skin::WORLD_HUD_LAYER,
                super::ui_skin::WORLD_HUD_LAYER_NAME,
                false,
            );
        }
        let inspection_before_controls = self.combat_inspection_frame;
        ui.with_game_font(UiGameFontSize::LARGE, || {
            self.draw_controls(
                ui,
                commands,
                names,
                actor_idle,
                defend_supported,
                scene_hits,
                hud_inspection.as_mut(),
            );
        });
        // Keep the active selector's snapshot when it already owns the passive inspector.
        if self.combat_inspection_frame != inspection_before_controls {
            hud_inspection = None;
        }
        let wheel_action = if let Some(skin) = &self.skin {
            let selected = self.selected_scene_labels(commands);
            let markers = self.timeline.markers(commands.battle(), selected, self.now);
            let battle = commands.battle();
            let track = self
                .timeline_track
                .get_or_insert_with(|| super::ui_skin::TimelineTrack::new(battle.game()));
            skin.timeline(ui, &self.models, &markers, track, hud_inspection.as_mut());
            if battle.game() == crate::GameType::PAL3A {
                let view = self
                    .five_spirit_hud
                    .get_or_insert_with(super::ui_skin::FiveSpiritHud::new);
                let stages = std::array::from_fn(|slot| battle.five_wheel_stage(slot));
                let source = self.source.filter(|&slot| {
                    self.pending.is_none()
                        && self.source_cancel_frames.is_none()
                        && battle.can_use_five_wheel(slot)
                });
                let action = skin.five_wheel(
                    ui,
                    stages,
                    battle.five_wheel_transform_level(),
                    source,
                    ui.combat_mouse_clicked(UiMouseButton::Left),
                    view,
                    hud_inspection.as_mut(),
                );
                skin.five_lineup_badge(
                    ui,
                    battle.five_lineup_element(),
                    battle.five_lineup_owner(),
                    view,
                    hud_inspection.as_mut(),
                );
                action
            } else {
                None
            }
        } else {
            None
        };
        if let Some(action) = wheel_action {
            match action {
                super::ui_skin::FiveWheelAction::Petal(slot) => {
                    self.choose_five_wheel_petal(commands, slot);
                }
                super::ui_skin::FiveWheelAction::Transform => {
                    self.choose_five_wheel_transform(commands);
                }
            }
        }
        (cancelling && self.source.is_none(), hud_inspection)
    }

    fn draw_controls(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        defend_supported: bool,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
        hud_inspection: Option<&mut UiInspectionCollector>,
    ) {
        let spell_keys = self.spell_keys.update([
            ui.is_key_down(UiKey::UpArrow),
            ui.is_key_down(UiKey::DownArrow),
            ui.is_key_down(UiKey::Enter),
        ]);
        let now = (ui.time() * 1000.) as u64 as u32;
        let spell_mouse = self
            .spell_mouse
            .update(ui.combat_mouse_down(UiMouseButton::Left), now);
        let right_mouse = self
            .right_mouse
            .update(ui.combat_mouse_down(UiMouseButton::Right), now);
        let [cancel_key, confirm_key, _] = self.cancel_keys.update([
            ui.is_key_down(UiKey::Escape),
            ui.is_key_down(UiKey::Enter) || ui.is_key_down(UiKey::Space),
            false,
        ]);
        if self.step_source_cancel_frames(ui, spell_mouse) {
            return;
        }
        self.cancel_unavailable_source(commands, actor_idle);
        // Native `F5` (`PAL3 0x513215`, `PAL3A 0x506b68`): cancel Party AI for all slots `0..5`.
        if ui.is_key_pressed_no_repeat(UiKey::F5) {
            self.request_cancel_all_ai();
        }
        // Native `PAL3 0x513297..0x513328` (`R`/`F`) and `PAL3A 0x506be3..0x506cb5` (`Q`/`R`/`F`).
        if ui.is_key_pressed_no_repeat(UiKey::R) {
            self.trigger_pal3a_quick_key(commands, Pal3aQuickKey::Repeat);
        }
        if ui.is_key_pressed_no_repeat(UiKey::F) {
            self.trigger_pal3a_quick_key(commands, Pal3aQuickKey::AutoAttack);
        }
        if commands.battle().game() == crate::GameType::PAL3A
            && ui.is_key_pressed_no_repeat(UiKey::Q)
        {
            self.trigger_pal3a_quick_key(commands, Pal3aQuickKey::Defend);
        }
        if let Some(source) = self.source {
            if self.pending.is_none() && self.has_pal3a_quick_command(source) {
                if let Some(cmd) = self.take_pal3a_quick_command(commands, source) {
                    self.selecting_target = false;
                    self.selecting_spell = false;
                    self.selecting_skill = false;
                    self.selecting_item = false;
                    self.selecting_ai = false;
                    self.selecting_lineup = false;
                    self.selecting_protect = false;
                    self.spell = None;
                    self.skill = None;
                    self.item = None;
                    self.target = None;
                    self.pending = Some(cmd);
                }
            }
        }
        let (skip_controls, skip_wheel_input, target_cancel) = self.step_target_frame_and_picking(
            ui,
            commands,
            cancel_key,
            confirm_key,
            right_mouse,
            scene_hits,
        );
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        self.draw_party_panel(ui, commands, names, actor_idle, height, hud_inspection);
        if skip_controls {
            if self.skin.is_some() {
                if self.selecting_spell {
                    self.draw_spell_menu(ui, commands, [false; 3], None, false);
                } else if self.selecting_skill {
                    self.draw_skill_menu(ui, commands, [false; 3], None, false);
                } else if self.selecting_item {
                    self.draw_item_menu(ui, commands, [false; 3], None, false);
                }
            }
            return;
        }
        // A returning native root must not receive the canceled target's input frame.
        if self.skin.is_some() && target_cancel && !self.selecting_target {
            return;
        }
        if self.draw_active_submenu(
            ui,
            commands,
            spell_keys,
            spell_mouse,
            cancel_key || right_mouse.first_clicked,
            target_cancel,
            scale,
        ) {
            return;
        }
        if let Some(skin) = self.skin.clone() {
            if self.source.is_none()
                || matches!(
                    self.pending,
                    Some(
                        BattleUiCommand::Defend { .. }
                            | BattleUiCommand::Flee { .. }
                            | BattleUiCommand::MagicSword { .. }
                            | BattleUiCommand::FiveWheelPetal { .. }
                            | BattleUiCommand::FiveWheelTransform { .. }
                            | BattleUiCommand::SetAi { .. }
                            | BattleUiCommand::SetProtect { .. }
                    )
                )
            {
                return;
            }
            if !self.selecting_target {
                self.draw_native_command_wheel(
                    ui,
                    &skin,
                    commands,
                    defend_supported,
                    skip_wheel_input,
                    spell_mouse,
                    width,
                    height,
                    scale,
                );
                return;
            }
        }
        if self.selecting_target && scene_hits.is_some() {
            return;
        }
        self.draw_fallback_command_window(
            ui,
            commands,
            names,
            defend_supported,
            width,
            height,
            scale,
        );
    }

    fn step_source_cancel_frames(
        &mut self,
        ui: &UiManager,
        spell_mouse: spell_selection::SpellMouseInput,
    ) -> bool {
        let Some(frames) = self.source_cancel_frames else {
            return false;
        };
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
                return true;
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
        true
    }

    fn step_target_frame_and_picking(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        cancel_key: bool,
        confirm_key: bool,
        right_mouse: spell_selection::SpellMouseInput,
        scene_hits: Option<[bool; ACTOR_SLOTS]>,
    ) -> (bool, bool, bool) {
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
                                    .is_some_and(spell_selection::spell_can_revive),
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
                } else if self.selecting_item {
                    self.open_item(commands);
                } else if self.selecting_skill {
                    self.open_skill(commands);
                } else {
                    self.target_frame = NativeTargetFrame::Returning;
                }
            }
            NativeTargetFrame::Detached | NativeTargetFrame::Returning => {}
        }
        if self.source.is_none() || self.selecting_target || self.selecting_spell {
            self.command_source = None;
        }
        // Native `0x4fd7ea..0x4fd81c`: mid-selection seal cancels Item (`0x106`, state 16)
        // or Spell (`0x105`, state 15) target picking and clears all target highlights.
        let sealed_target_cancel = self
            .source
            .and_then(|slot| commands.battle().actor(slot))
            .is_some_and(|actor| {
                (self.item.is_some() && actor.item_sealed)
                    || (self.spell.is_some() && actor.magic_sealed)
            });
        let target_cancel = !skip_controls
            && self.selecting_target
            && (cancel_key || right_mouse.first_clicked || sealed_target_cancel);
        // The native wheel ignores 0x80; spell cancellation is arbitrated before its children.
        if self.skin.is_none()
            && !self.selecting_target
            && (ui.is_key_pressed_no_repeat(UiKey::Escape)
                || ui.combat_mouse_clicked(UiMouseButton::Right))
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
                if ui.is_key_pressed_no_repeat(UiKey::Tab) {
                    self.cycle_target_keyboard(commands);
                }
                if self.spell_mouse.target_clicked() || (!target_cancel && confirm_key) {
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
        (skip_controls, skip_wheel_input, target_cancel)
    }

    fn draw_party_panel(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        actor_idle: [bool; ACTOR_SLOTS],
        height: f32,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if let Some(skin) = self.skin.clone() {
            let enabled = std::array::from_fn(|slot| {
                self.pending.is_none()
                    && actor_idle[slot]
                    && commands.ready_actors().any(|source| source == slot)
            });
            if let Some(role) = skin.party(
                ui,
                self.party.as_ref().unwrap(),
                commands.battle(),
                enabled,
                self.party_view.as_mut().unwrap(),
                inspection,
            ) {
                self.select_source(commands, role);
            }
            return;
        }
        ui.with_immediate_window(
            "PAL3 battle party",
            ImmediateWindowOptions {
                position: Some([12., height - 12.]),
                pivot: Some([0., 1.]),
                auto_resize: true,
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                ..Default::default()
            },
            |imm| {
                for (slot, name) in names.iter().enumerate().take(5) {
                    let Some(actor) = commands.battle().actor(slot) else {
                        continue;
                    };
                    let enabled =
                        actor_idle[slot] && commands.ready_actors().any(|source| source == slot);
                    let current = actor.vitals.current;
                    imm.text(format!(
                        "{name}  精 {}  气 {}  神 {}",
                        current.hp, current.qi, current.mp
                    ));
                    if let Some(meter) = commands.battle().timeline().meter(slot) {
                        imm.progress_bar(
                            (meter.ready as f32 / READY_THRESHOLD as f32).clamp(0., 1.),
                            [240., 8.],
                            Some(""),
                        );
                    }
                    let label = format!("选择 {name}##battle-role-{slot}");
                    if imm.with_disabled(!enabled || self.pending.is_some(), || {
                        imm.combat_button(&label)
                    }) {
                        self.select_source(commands, slot);
                    }
                }
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_active_submenu(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        spell_keys: [bool; 3],
        spell_mouse: spell_selection::SpellMouseInput,
        canceled: bool,
        target_cancel: bool,
        scale: f32,
    ) -> bool {
        if self.selecting_spell {
            // The hidden spell root did not receive the target's cancel frame.
            if !target_cancel {
                self.draw_spell_menu(
                    ui,
                    commands,
                    spell_keys,
                    Some(spell_mouse),
                    self.skin.is_some() && canceled,
                );
            }
            return true;
        }
        if self.selecting_ai {
            if let Some(skin) = self.skin.clone() {
                if canceled {
                    self.selecting_ai = false;
                    self.ai_ok_pressed = false;
                } else if let Some(source) = self.source.filter(|&slot| slot < 5) {
                    self.draw_native_ai_window(ui, &skin, source, scale, spell_mouse);
                }
                return true;
            }
        }
        if self.selecting_lineup {
            if let Some(skin) = self.skin.clone() {
                if canceled {
                    self.close_lineup();
                } else {
                    self.draw_native_lineup_window(ui, &skin, commands, scale);
                }
                return true;
            }
        }
        if self.selecting_protect {
            if let Some(skin) = self.skin.clone() {
                if canceled {
                    self.close_protect();
                } else {
                    self.draw_native_protect_window(ui, &skin, commands, scale, spell_mouse);
                }
                return true;
            }
        }
        if self.selecting_skill && self.skin.is_some() {
            if !target_cancel {
                self.draw_skill_menu(ui, commands, spell_keys, Some(spell_mouse), canceled);
            }
            return true;
        }
        if self.selecting_item && self.skin.is_some() {
            if !target_cancel {
                self.draw_item_menu(ui, commands, spell_keys, Some(spell_mouse), canceled);
            }
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn command_wheel_enabled(
        &self,
        commands: &BattleCommands,
        source: usize,
        defend_supported: bool,
    ) -> [bool; 9] {
        let actor = commands.battle().actor(source);
        let magic_sealed = actor
            .and_then(|actor| actor.native_condition(15))
            .unwrap_or(false);
        let item_sealed = actor
            .and_then(|actor| actor.native_condition(16))
            .unwrap_or(false);
        // Native PAL3A `0x4d0080..0x4d0120` (slot 0 Wolf) & `0x4d0121..0x4d01c7` (slot 2 4308):
        // - Wolf form disables Skill (+0x50), Magic (+0x54), Item (+0x58), AI (+0x64).
        // - Peach-Beast form disables Attack (+0x4c), Skill (+0x50), Item (+0x58), AI (+0x64).
        let transformed = actor.is_some_and(|actor| actor.transformed);
        let wolf_transformed = source == 0 && transformed;
        let beast_transformed = source == 2 && transformed;
        let mut enabled = [false; 9];
        enabled[0] = self.pending.is_none()
            && !beast_transformed
            && !Self::attack_targets(commands, source).is_empty();
        enabled[1] = self.pending.is_none()
            && self.spell_data.is_some()
            && commands.battle().party_magic().is_some()
            && !wolf_transformed
            && !beast_transformed;
        enabled[2] = self.pending.is_none()
            && self.spell_data.is_some()
            && commands.battle().party_magic().is_some()
            && (!magic_sealed || beast_transformed)
            && !wolf_transformed;
        enabled[3] = self.pending.is_none()
            && self.spell_data.is_some()
            && self.inventory.is_some()
            && !item_sealed
            && !wolf_transformed
            && !beast_transformed;
        enabled[4] = self.pending.is_none() && commands.can_lineup();
        enabled[5] = self.pending.is_none() && !wolf_transformed && !beast_transformed;
        enabled[6] = self.pending.is_none() && self.flee_supported && !item_sealed;
        enabled[7] = self.pending.is_none() && commands.can_open_protect(source);
        enabled[8] = self.pending.is_none() && defend_supported;
        enabled
    }

    fn draw_native_command_wheel(
        &mut self,
        ui: &UiManager,
        skin: &BattleUiSkin,
        commands: &BattleCommands,
        defend_supported: bool,
        skip_wheel_input: bool,
        spell_mouse: spell_selection::SpellMouseInput,
        width: f32,
        height: f32,
        scale: f32,
    ) {
        let source = self.source.unwrap();
        if self.command_source != Some(source) {
            self.command_source = Some(source);
            self.command_buttons.focused = None;
            self.audio.push(super::audio_playback::AudioCue {
                name: "wa003".into(),
            });
        }
        let enabled = self.command_wheel_enabled(commands, source, defend_supported);
        self.command_enabled = enabled;
        let [left, top, right, bottom] = super::ui_skin::COMMAND_PANEL;
        let mut inspection = None;
        ui.with_immediate_window(
            "PAL3 native battle commands",
            ImmediateWindowOptions {
                position: Some([
                    (width - 800. * scale) / 2. + left * scale,
                    (height - 600. * scale) / 2. + top * scale,
                ]),
                size: Some([(right - left) * scale, (bottom - top) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                let magic_sword_visible = Self::magic_sword_button_visible(commands, source);
                let wheel_keys_active = !skip_wheel_input
                    && !self.selecting_target
                    && !self.selecting_spell
                    && !self.selecting_skill
                    && !self.selecting_item
                    && !self.selecting_ai
                    && !self.selecting_lineup
                    && !self.selecting_protect;
                let key_command = if wheel_keys_active {
                    let key = if imm.is_key_pressed_no_repeat(UiKey::UpArrow) {
                        Some(super::ui_skin::CommandWheelKey::Up)
                    } else if imm.is_key_pressed_no_repeat(UiKey::DownArrow) {
                        Some(super::ui_skin::CommandWheelKey::Down)
                    } else if imm.is_key_pressed_no_repeat(UiKey::LeftArrow) {
                        Some(super::ui_skin::CommandWheelKey::Left)
                    } else if imm.is_key_pressed_no_repeat(UiKey::RightArrow) {
                        Some(super::ui_skin::CommandWheelKey::Right)
                    } else if imm.is_key_pressed_no_repeat(UiKey::Enter)
                        || imm.is_key_pressed_no_repeat(UiKey::Space)
                    {
                        Some(super::ui_skin::CommandWheelKey::Confirm)
                    } else if self.command_buttons.focused.is_some()
                        && imm.is_key_pressed_no_repeat(UiKey::Escape)
                    {
                        Some(super::ui_skin::CommandWheelKey::Reset)
                    } else {
                        None
                    };
                    key.and_then(|k| self.command_buttons.handle_key(enabled, k))
                } else {
                    None
                };
                let mouse_command = if skip_wheel_input {
                    None
                } else {
                    skin.command_input(
                        imm,
                        enabled,
                        scale,
                        &mut self.command_buttons,
                        spell_mouse,
                        true,
                    )
                };
                let command = mouse_command.or(key_command);
                let magic_sword_clicked = if skip_wheel_input || command.is_some() {
                    self.command_buttons.magic_sword_state = 0;
                    false
                } else {
                    skin.magic_sword_input(
                        imm,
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
                                | BattleUiCommand::FiveWheelPetal { .. }
                                | BattleUiCommand::FiveWheelTransform { .. }
                                | BattleUiCommand::SetAi { .. }
                                | BattleUiCommand::SetProtect { .. }
                        )
                    )
                {
                    inspection = self.begin_combat_inspection(ui, UiScreenId(4));
                    skin.commands(
                        imm,
                        enabled,
                        scale,
                        &mut self.command_buttons,
                        source,
                        magic_sword_visible,
                        inspection.as_mut(),
                    );
                }
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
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
                skin,
                source,
                scale,
                spell_selection::SpellMouseInput::default(),
            );
        } else if self.selecting_lineup {
            self.draw_native_lineup_window(ui, skin, commands, scale);
        } else if self.selecting_protect {
            self.draw_native_protect_window(
                ui,
                skin,
                commands,
                scale,
                spell_selection::SpellMouseInput::default(),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_fallback_command_window(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        names: &[String; ACTOR_SLOTS],
        defend_supported: bool,
        width: f32,
        height: f32,
        scale: f32,
    ) {
        ui.with_immediate_window(
            "PAL3 battle commands",
            ImmediateWindowOptions {
                position: Some([
                    width - 12.,
                    height
                        - if self.skin.is_some() {
                            120. * scale
                        } else {
                            12.
                        },
                ]),
                pivot: Some([1., 1.]),
                auto_resize: true,
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                ..Default::default()
            },
            |imm| {
                let Some(source) = self.source else {
                    imm.text("等待行动");
                    return;
                };
                imm.text(&names[source]);
                if self.selecting_target {
                    imm.text(if self.spell.is_some() {
                        "选择仙术目标"
                    } else if self.item.is_some() {
                        "选择物品目标"
                    } else if self.skill.is_some() {
                        "选择特技目标"
                    } else {
                        "选择攻击目标"
                    });
                    for target in self.selection_targets(commands) {
                        if imm.combat_disabled_button(
                            self.pending.is_some(),
                            format!("{}##battle-target-{target}", names[target]),
                        ) {
                            self.choose_target(commands, target);
                        }
                        if imm.is_item_hovered() {
                            self.target = Some(target);
                        }
                    }
                } else if self.selecting_ai {
                    imm.text("AI策略");
                    for (index, label) in ["攻击", "物品", "特技", "仙术", "积极", "AI"]
                        .into_iter()
                        .enumerate()
                    {
                        let mark = if self.ai_toggles[index] { "[x]" } else { "[ ]" };
                        if imm.combat_button(format!("{mark} {label}##battle-ai-{index}")) {
                            self.toggle_ai_option(index);
                        }
                    }
                    if imm.combat_button("确定##battle-ai-ok") {
                        self.confirm_ai();
                    }
                } else if self.selecting_lineup {
                    imm.text("阵形调整");
                    for role in 0..5 {
                        let Some(actor) = commands.battle().actor(role) else {
                            continue;
                        };
                        let mark = if self.lineup_selected_role == Some(role) {
                            ">"
                        } else {
                            " "
                        };
                        if imm.combat_disabled_button(
                            actor.vitals.current.hp <= 0,
                            format!(
                                "{mark} {} (阵位{})##battle-lineup-role-{role}",
                                names[role], actor.formation
                            ),
                        ) {
                            self.lineup_selected_role = Some(role);
                        }
                    }
                    if let Some(role) = self.lineup_selected_role {
                        for (index, label) in
                            ["水", "火", "雷", "风", "土", "中"].into_iter().enumerate()
                        {
                            let formation = index as i32 + 1;
                            if imm.combat_button(format!(
                                "移至{label}({formation})##battle-lineup-slot-{formation}"
                            )) {
                                self.request_lineup_swap(commands, role, formation);
                            }
                        }
                    }
                } else if self.selecting_protect {
                    imm.text("援护对象");
                    for role in commands.battle().protect_heroine_slots() {
                        let Some(actor) = commands.battle().actor(role) else {
                            continue;
                        };
                        let mark = if self.protect_choice == Some(role) {
                            "[x]"
                        } else {
                            "[ ]"
                        };
                        if imm.combat_disabled_button(
                            actor.vitals.current.hp <= 0,
                            format!(
                                "{mark} {} (好感{})##battle-protect-role-{role}",
                                names[role], actor.favor
                            ),
                        ) {
                            self.toggle_protect_role(commands, role);
                        }
                    }
                    if imm.combat_button("确定##battle-protect-ok") {
                        self.confirm_protect();
                    }
                } else if self.selecting_skill {
                    self.draw_fallback_skill_list(imm, commands, source);
                } else if self.selecting_item {
                    self.draw_fallback_item_list(imm, commands);
                } else {
                    self.draw_fallback_root_buttons(imm, commands, source, defend_supported);
                }
                if imm.combat_button("取消") {
                    self.back();
                }
            },
        );
    }

    fn draw_fallback_skill_list(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        source: usize,
    ) {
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
                let executable =
                    row.enabled && self.skill_availability(commands, row.definition.id).is_ok();
                if ui.combat_disabled_button(
                    !executable,
                    format!(
                        "{} (气{})##battle-skill-{}",
                        row.definition.name, row.qi_cost, row.definition.id
                    ),
                ) && executable
                {
                    activated = Some(row.definition.id);
                }
                if ui.is_item_hovered_when_disabled() {
                    let mut tooltip = vec![row.description().to_owned()];
                    if !row.enabled {
                        tooltip.push("条件不足，不能使用".to_owned());
                    } else if !executable {
                        tooltip.push("该特技暂不支持使用".to_owned());
                    }
                    ui.combat_tooltip(&tooltip);
                }
            }
            if let Some(skill) = activated {
                self.begin_skill(commands, skill);
            }
        }
    }

    fn cycle_pal3a_item_tab(&mut self, ui: &ImmediateUi, commands: &BattleCommands) {
        // Native PAL3A `CCBItemWindow::Update` (`0x5108b7..0x510926`):
        // Tab/Right increments active item tab mod 3; Left decrements mod 3.
        if commands.battle().game() != crate::GameType::PAL3A {
            return;
        }
        if ui.is_key_pressed_no_repeat(UiKey::Tab) || ui.is_key_pressed_no_repeat(UiKey::RightArrow)
        {
            self.item_tab = (self.item_tab + 1) % 3;
            self.item_description.clear();
            if self.skin.is_some() {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa001".into(),
                });
            }
        }
        if ui.is_key_pressed_no_repeat(UiKey::LeftArrow) {
            self.item_tab = (self.item_tab + 2) % 3;
            self.item_description.clear();
            if self.skin.is_some() {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa001".into(),
                });
            }
        }
    }

    fn draw_fallback_item_list(&mut self, ui: &ImmediateUi, commands: &BattleCommands) {
        self.cycle_pal3a_item_tab(ui, commands);
        ui.text("物品");
        for (index, label) in ["恢复", "攻击", "辅助"].into_iter().enumerate() {
            if index > 0 {
                ui.same_line();
            }
            if ui.combat_button(format!("{label}##battle-item-tab-{index}")) {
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
                let executable =
                    row.enabled && self.item_availability(commands, row.definition.id).is_ok();
                if ui.combat_disabled_button(
                    !executable,
                    format!(
                        "{} x{}##battle-item-{}",
                        row.definition.name, row.count, row.definition.id
                    ),
                ) && executable
                {
                    activated = Some(row.definition.id);
                }
                if ui.is_item_hovered_when_disabled() {
                    let mut tooltip = vec![row.description().to_owned()];
                    if !row.enabled {
                        tooltip.push("尚未蓄力，不能使用".to_owned());
                    } else if !executable {
                        tooltip.push("该物品暂不支持在战斗中使用".to_owned());
                    }
                    ui.combat_tooltip(&tooltip);
                }
            }
            if let Some(item_id) = activated {
                self.begin_item(commands, item_id);
            }
        }
        if ui.combat_button("返回##battle-item-back") {
            self.close_item();
        }
    }

    fn draw_fallback_root_buttons(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        source: usize,
        defend_supported: bool,
    ) {
        let enabled = self.command_wheel_enabled(commands, source, defend_supported);
        {
            if ui.combat_disabled_button(!enabled[0], "攻击") {
                self.begin_attack(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[1], "特技") {
                self.open_skill(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[2], "仙术") {
                self.open_spells(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[3], "物品") {
                self.open_item(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[8], "防御") {
                self.choose_defend();
            }
            if !defend_supported && ui.is_item_hovered_when_disabled() {
                ui.combat_tooltip(&["尚未实现，不能使用".to_owned()]);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[4], "阵形") {
                self.open_lineup(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[5], "AI") {
                self.open_ai(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[7], "援护") {
                self.open_protect(commands);
            }
        }
        {
            if ui.combat_disabled_button(!enabled[6], "逃跑") {
                self.choose_flee();
            }
            if !self.flee_supported && ui.is_item_hovered_when_disabled() {
                ui.combat_tooltip(&["尚未实现，不能使用".to_owned()]);
            }
        }
    }

    fn native_panel_pointer_enabled(
        &self,
        ui: &ImmediateUi,
        root: [f32; 2],
        panel: [f32; 4],
        scale: f32,
    ) -> bool {
        // Native roots receive held scene input; ImGui's outside-click ownership
        // otherwise suppresses hover until that mouse button is released.
        ui.is_window_hovered_blocked()
            || (self.skin.is_some() && ui.combat_any_mouse_down() && {
                let point = ui.combat_mouse_pos();
                point[0] >= root[0]
                    && point[0] < root[0] + (panel[2] - panel[0]) * scale
                    && point[1] >= root[1]
                    && point[1] < root[1] + (panel[3] - panel[1]) * scale
            })
    }

    /// Native `CBSkillList` (`0x517bd3..0x517beb`, `0x51ad90..0x51b108`, `0x4dcd40..0x4dcf70`).
    /// Displays up to 6 owned `kind == 0` skills with Qi costs, hover highlight, and `$`-stripped
    /// descriptions; verified skill rows enter target picking or immediate dispatch.
    fn draw_skill_menu(
        &mut self,
        ui: &UiManager,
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
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::SKILL_PANEL;
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let delta_time = ui.delta_time();
        let mut inspection = None;
        ui.with_immediate_window(
            "PAL3 battle skills",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([(panel[2] - panel[0]) * scale, (panel[3] - panel[1]) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: self.skin.is_none(),
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                if self.skin.is_some() && canceled {
                    self.close_skill();
                    return;
                }
                let list = spell_selection::skill_list_for_game(commands.battle().game());
                let root = imm.window_pos();
                let pointer_enabled = self.native_panel_pointer_enabled(imm, root, panel, scale);
                let mouse = if input.is_some() && pointer_enabled {
                    [
                        ((imm.combat_mouse_pos()[0] - root[0]) / scale - list[0]).floor() as i32,
                        ((imm.combat_mouse_pos()[1] - root[1]) / scale - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                if let Some(input) = input {
                    if self.handle_skill_menu_input(
                        imm,
                        commands,
                        &rows,
                        pointer_enabled,
                        keys,
                        input,
                        mouse,
                        delta_time,
                    ) {
                        return;
                    }
                } else {
                    let game = commands.battle().game();
                    let layout = super::spell_scroll::ScrollLayout::for_list(game, list, 30);
                    self.skill_scroll.update_with_layout(
                        layout,
                        rows.len(),
                        [-1, -1],
                        0,
                        false,
                        false,
                        delta_time,
                    );
                }
                let first = self.skill_scroll.first;
                let scroll_pieces = self.skill_scroll.pieces();
                if self.skin.is_some() {
                    inspection = self.begin_combat_inspection(ui, UiScreenId(9));
                }
                self.render_skill_menu_rows(
                    imm,
                    commands,
                    source,
                    &rows,
                    first,
                    &scroll_pieces,
                    root,
                    list,
                    mouse,
                    scale,
                    inspection.as_mut(),
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_skill_menu_input(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        rows: &[spell_selection::SkillRow],
        pointer_enabled: bool,
        keys: [bool; 3],
        input: spell_selection::SpellMouseInput,
        mouse: [i32; 2],
        delta_time: f32,
    ) -> bool {
        let game = commands.battle().game();
        let list = spell_selection::skill_list_for_game(game);
        let layout = super::spell_scroll::ScrollLayout::for_list(game, list, 30);
        let scroll_input = self.skill_scroll.update_with_layout(
            layout,
            rows.len(),
            mouse,
            if pointer_enabled {
                (ui.combat_mouse_wheel() * 120.) as i32
            } else {
                0
            },
            input.clicked,
            input.held,
            delta_time,
        );
        if scroll_input.consumed {
            return false;
        }
        let mut first = self.skill_scroll.first;
        let hovered = ((0..layout.scroll_left()).contains(&mouse[0])
            && (4..layout.height).contains(&mouse[1]))
        .then(|| first + ((mouse[1] - 4) / 19) as usize)
        .filter(|&row| row < rows.len());
        if let Some(selected) = hovered {
            if self.skill_hover != Some(selected) {
                self.skill_hover = Some(selected);
                self.skill_description = rows[selected].description().to_owned();
            }
            if input.first_clicked {
                let row = &rows[selected];
                if row.enabled && self.skill_availability(commands, row.definition.id).is_ok() {
                    if self.begin_skill(commands, row.definition.id) && self.skin.is_some() {
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa002".into(),
                        });
                        self.target_frame = NativeTargetFrame::SpellQueued;
                    }
                    return true;
                } else if self.skin.is_some() {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                }
            }
        } else if self.skill_hover.is_some_and(|row| row >= rows.len()) {
            self.skill_hover = None;
        }
        if !rows.is_empty() {
            let direction = if keys[0] {
                Some(false)
            } else if keys[1] {
                Some(true)
            } else {
                None
            };
            if let Some(down) = direction {
                let next = match self.skill_hover {
                    Some(current) if down => (current + 1).min(rows.len() - 1),
                    Some(current) => current.saturating_sub(1),
                    None => first,
                };
                if next < first {
                    first = self.skill_scroll.keyboard_shift(false);
                } else if next >= first + layout.visible_rows {
                    first = self.skill_scroll.keyboard_shift(true);
                }
                self.skill_hover = Some(next);
                self.skill_description = rows[next].description().to_owned();
            }
            if keys[2] {
                if let Some(selected) = self.skill_hover {
                    let row = &rows[selected];
                    if row.enabled && self.skill_availability(commands, row.definition.id).is_ok() {
                        if self.begin_skill(commands, row.definition.id) && self.skin.is_some() {
                            self.audio.push(super::audio_playback::AudioCue {
                                name: "wa002".into(),
                            });
                            self.target_frame = NativeTargetFrame::SpellQueued;
                        }
                        return true;
                    } else if self.skin.is_some() {
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa004".into(),
                        });
                    }
                }
            }
        }
        let _ = first;
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn render_skill_menu_rows(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        source: usize,
        rows: &[spell_selection::SkillRow],
        first: usize,
        scroll_pieces: &[(usize, [i32; 4])],
        root: [f32; 2],
        list: [f32; 4],
        mouse: [i32; 2],
        scale: f32,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let game = commands.battle().game();
        let remaining = rows.get(first..).unwrap_or_default();
        let visible = &remaining[..remaining.len().min(spell_selection::visible_rows(list))];
        let executable: Vec<_> = visible
            .iter()
            .map(|row| row.enabled && self.skill_availability(commands, row.definition.id).is_ok())
            .collect();
        if let Some(skin) = &self.skin {
            let selected = self
                .skill_hover
                .and_then(|row| row.checked_sub(first))
                .filter(|&row| visible.get(row).is_some_and(|row| row.enabled));
            let panel = self
                .skill_panel
                .get_or_insert_with(|| super::ui_skin::CombatListPanel::for_skills(game));
            skin.skill_panel(
                ui,
                scale,
                source,
                visible,
                &executable,
                selected,
                scroll_pieces,
                panel,
                inspection,
            );
        }
        let actor_qi = commands
            .battle()
            .actor(source)
            .map_or(0, |actor| actor.vitals.current.qi);
        let content_width = (list[2] - list[0] - 16.).max(0.);
        let list_height = (list[3] - list[1]).round() as i32;
        ui.with_clip_rect(
            [root[0] + list[0] * scale, root[1] + list[1] * scale],
            [root[0] + list[2] * scale, root[1] + list[3] * scale],
            false,
            || {
                for (index, (row, executable)) in visible.iter().zip(executable).enumerate() {
                    ui.set_cursor_pos([
                        list[0] * scale,
                        (list[1] + 4. + index as f32 * 19.) * scale,
                    ]);
                    ui.with_disabled(!executable, || {
                        ui.invisible_button(
                            &format!("##skill-{}", row.definition.id),
                            [content_width * scale, 19. * scale],
                        );
                    });
                    let hovered = ui.is_item_hovered_when_disabled()
                        && (0..content_width as i32).contains(&mouse[0])
                        && (4..list_height).contains(&mouse[1]);
                    if self.skin.is_none() {
                        draw_skill_row_text(
                            row,
                            game,
                            index,
                            executable,
                            window_row_text(ui, root, scale),
                        );
                    }
                    if hovered {
                        let mut tooltip = vec![row.description().to_owned()];
                        if actor_qi < row.qi_cost {
                            tooltip.push(format!("气不足 (需要 {})", row.qi_cost));
                        } else if !row.enabled {
                            tooltip.push("条件不足，不能使用".to_owned());
                        } else if !executable {
                            tooltip.push("该特技暂不支持使用".to_owned());
                        }
                        ui.combat_tooltip(&tooltip);
                    }
                }
            },
        );
        for glyph in spell_selection::skill_description_glyphs_for_game(
            commands.battle().game(),
            &self.skill_description,
        ) {
            draw_spell_text(
                ui,
                glyph.ch.encode_utf8(&mut [0; 4]),
                [
                    root[0] + glyph.position[0] * scale,
                    root[1] + (glyph.position[1] - 16.) * scale,
                ],
                scale,
                [0., 0., 0., 144. / 255.],
            );
        }
    }

    /// Native `CBItemList` (`0x517af3`, `0x519c50..0x51a250`, `0x4dd340..0x4dd640`, `0x4f95f0..0x4f9782`).
    /// Displays the 3 native tabs (`recover`, `attack`, `treasure`), 5-row scrollable item list
    /// with counts, hover highlight, and `$`-stripped descriptions; verified item rows enter
    /// target picking or immediate dispatch.
    fn draw_item_menu(
        &mut self,
        ui: &UiManager,
        commands: &BattleCommands,
        keys: [bool; 3],
        input: Option<spell_selection::SpellMouseInput>,
        canceled: bool,
    ) {
        let Some(source) = self.source else {
            self.close_item();
            return;
        };
        let Some(data) = self.spell_data.as_ref().cloned() else {
            self.close_item();
            return;
        };
        let Some(inventory) = self.inventory.as_ref().cloned() else {
            self.close_item();
            return;
        };
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::item_panel_for_game(commands.battle().game());
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let delta_time = ui.delta_time();
        let mut inspection = None;
        ui.with_immediate_window(
            "PAL3 battle items",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([(panel[2] - panel[0]) * scale, (panel[3] - panel[1]) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: self.skin.is_none(),
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                if self.skin.is_some() && canceled {
                    self.close_item();
                    return;
                }
                let list = spell_selection::item_list_for_game(commands.battle().game());
                let root = imm.window_pos();
                let pointer_enabled = self.native_panel_pointer_enabled(imm, root, panel, scale);
                let local_mouse = if input.is_some() && pointer_enabled {
                    [
                        (imm.combat_mouse_pos()[0] - root[0]) / scale,
                        (imm.combat_mouse_pos()[1] - root[1]) / scale,
                    ]
                } else {
                    [-1., -1.]
                };
                let hovered_tab = if self.skin.is_some() {
                    self.item_panel
                        .get_or_insert_with(|| {
                            super::ui_skin::CombatListPanel::for_items(commands.battle().game())
                        })
                        .tab_at(local_mouse)
                } else {
                    spell_selection::ITEM_TAB_RECTS.iter().position(|rect| {
                        local_mouse[0] >= rect[0]
                            && local_mouse[0] < rect[2]
                            && local_mouse[1] >= rect[1]
                            && local_mouse[1] < rect[3]
                    })
                };
                if let Some(input) = input {
                    self.cycle_pal3a_item_tab(imm, commands);
                    if input.clicked
                        && let Some(index) = hovered_tab
                        && self.item_tab != index
                    {
                        self.item_tab = index;
                        self.item_description.clear();
                        if self.skin.is_some() {
                            self.audio.push(super::audio_playback::AudioCue {
                                name: "wa001".into(),
                            });
                        }
                    }
                }
                let rows = spell_selection::item_rows_with_charges(
                    &data,
                    &inventory,
                    self.item_tab,
                    commands.battle().spirit_bead_charges(),
                );
                let mouse = if input.is_some() && pointer_enabled {
                    [
                        (local_mouse[0] - list[0]).floor() as i32,
                        (local_mouse[1] - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                if let Some(input) = input {
                    if self.handle_item_menu_input(
                        imm,
                        commands,
                        &rows,
                        pointer_enabled,
                        keys,
                        input,
                        mouse,
                        delta_time,
                    ) {
                        return;
                    }
                } else {
                    let game = commands.battle().game();
                    let slider_h = if game == crate::GameType::PAL3A {
                        28
                    } else {
                        30
                    };
                    let layout = super::spell_scroll::ScrollLayout::for_list(game, list, slider_h);
                    self.item_scroll[self.item_tab].update_with_layout(
                        layout,
                        rows.len(),
                        [-1, -1],
                        0,
                        false,
                        false,
                        delta_time,
                    );
                }
                let first = self.item_scroll[self.item_tab].first;
                let scroll_pieces = self.item_scroll[self.item_tab].pieces();
                if self.skin.is_some() {
                    inspection = self.begin_combat_inspection(ui, UiScreenId(10));
                }
                self.render_item_menu_rows(
                    imm,
                    commands,
                    source,
                    &rows,
                    first,
                    &scroll_pieces,
                    root,
                    list,
                    mouse,
                    scale,
                    hovered_tab,
                    inspection.as_mut(),
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_item_menu_input(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        rows: &[spell_selection::ItemRow],
        pointer_enabled: bool,
        keys: [bool; 3],
        input: spell_selection::SpellMouseInput,
        mouse: [i32; 2],
        delta_time: f32,
    ) -> bool {
        let tab = self.item_tab;
        let game = commands.battle().game();
        let list = spell_selection::item_list_for_game(game);
        let slider_h = if game == crate::GameType::PAL3A {
            28
        } else {
            30
        };
        let layout = super::spell_scroll::ScrollLayout::for_list(game, list, slider_h);
        let scroll_input = self.item_scroll[tab].update_with_layout(
            layout,
            rows.len(),
            mouse,
            if pointer_enabled {
                (ui.combat_mouse_wheel() * 120.) as i32
            } else {
                0
            },
            input.clicked,
            input.held,
            delta_time,
        );
        if scroll_input.consumed {
            return false;
        }
        let mut first = self.item_scroll[tab].first;
        let hovered = ((0..layout.scroll_left()).contains(&mouse[0])
            && (4..layout.height).contains(&mouse[1]))
        .then(|| first + ((mouse[1] - 4) / 19) as usize)
        .filter(|&row| row < rows.len());
        let mut activated_item = None;
        if let Some(selected) = hovered {
            if self.item_hover[tab] != Some(selected) {
                self.item_hover[tab] = Some(selected);
                self.item_description = rows[selected].description().to_owned();
            }
            if input.first_clicked {
                let row = &rows[selected];
                if row.enabled && self.item_availability(commands, row.definition.id).is_ok() {
                    activated_item = Some(row.definition.id);
                } else if self.skin.is_some() {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                }
            }
        } else if self.item_hover[tab].is_some_and(|row| row >= rows.len()) {
            self.item_hover[tab] = None;
        }
        if !rows.is_empty() {
            let direction = if keys[0] {
                Some(false)
            } else if keys[1] {
                Some(true)
            } else {
                None
            };
            if let Some(down) = direction {
                let next = match self.item_hover[tab] {
                    Some(current) if down => (current + 1).min(rows.len() - 1),
                    Some(current) => current.saturating_sub(1),
                    None => first,
                };
                if next < first {
                    first = self.item_scroll[tab].keyboard_shift(false);
                } else if next >= first + layout.visible_rows {
                    first = self.item_scroll[tab].keyboard_shift(true);
                }
                self.item_hover[tab] = Some(next);
                self.item_description = rows[next].description().to_owned();
            }
            if keys[2] {
                if let Some(selected) = self.item_hover[tab] {
                    let row = &rows[selected];
                    if row.enabled && self.item_availability(commands, row.definition.id).is_ok() {
                        activated_item = Some(row.definition.id);
                    } else if self.skin.is_some() {
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa004".into(),
                        });
                    }
                }
            }
        }
        let _ = first;
        if let Some(item_id) = activated_item {
            if self.begin_item(commands, item_id) && self.skin.is_some() {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa002".into(),
                });
                self.target_frame = NativeTargetFrame::SpellQueued;
            }
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn render_item_menu_rows(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        source: usize,
        rows: &[spell_selection::ItemRow],
        first: usize,
        scroll_pieces: &[(usize, [i32; 4])],
        root: [f32; 2],
        list: [f32; 4],
        mouse: [i32; 2],
        scale: f32,
        hovered_tab: Option<usize>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let remaining = rows.get(first..).unwrap_or_default();
        let visible = &remaining[..remaining.len().min(spell_selection::visible_rows(list))];
        let executable: Vec<_> = visible
            .iter()
            .map(|row| row.enabled && self.item_availability(commands, row.definition.id).is_ok())
            .collect();
        if let Some(skin) = &self.skin {
            let selected = self.item_hover[self.item_tab]
                .and_then(|row| row.checked_sub(first))
                .filter(|&row| visible.get(row).is_some_and(|row| row.enabled));
            let panel = self.item_panel.get_or_insert_with(|| {
                super::ui_skin::CombatListPanel::for_items(commands.battle().game())
            });
            skin.item_panel(
                ui,
                scale,
                source,
                self.item_tab,
                visible,
                &executable,
                selected,
                scroll_pieces,
                panel,
                hovered_tab,
                inspection,
            );
        }
        let content_width = (list[2] - list[0] - 16.).max(0.);
        let list_height = (list[3] - list[1]).round() as i32;
        ui.with_clip_rect(
            [root[0] + list[0] * scale, root[1] + list[1] * scale],
            [root[0] + list[2] * scale, root[1] + list[3] * scale],
            false,
            || {
                for (index, (row, executable)) in visible.iter().zip(executable).enumerate() {
                    ui.set_cursor_pos([
                        list[0] * scale,
                        (list[1] + 4. + index as f32 * 19.) * scale,
                    ]);
                    ui.with_disabled(!executable, || {
                        ui.invisible_button(
                            &format!("##item-{}", row.definition.id),
                            [content_width * scale, 19. * scale],
                        );
                    });
                    let hovered = ui.is_item_hovered_when_disabled()
                        && (0..content_width as i32).contains(&mouse[0])
                        && (4..list_height).contains(&mouse[1]);
                    if self.skin.is_none() {
                        draw_item_row_text(
                            row,
                            index,
                            executable,
                            window_row_text(ui, root, scale),
                        );
                    }
                    if hovered {
                        ui.combat_tooltip(&[row.description().to_owned()]);
                    }
                }
            },
        );
        for glyph in spell_selection::item_description_glyphs_for_game(
            commands.battle().game(),
            &self.item_description,
        ) {
            draw_spell_text(
                ui,
                glyph.ch.encode_utf8(&mut [0; 4]),
                [
                    root[0] + glyph.position[0] * scale,
                    root[1] + (glyph.position[1] - 16.) * scale,
                ],
                scale,
                [0., 0., 0., 144. / 255.],
            );
        }
    }

    fn draw_native_ai_window(
        &mut self,
        ui: &UiManager,
        skin: &BattleUiSkin,
        source: usize,
        scale: f32,
        input: spell_selection::SpellMouseInput,
    ) {
        let [width, height] = ui.combat_display_size();
        let [left, top, right, bottom] = super::ui_skin::AI_WINDOW_PANEL;
        let mut action = None;
        let mut inspection = self.begin_combat_inspection(ui, UiScreenId(7));
        ui.with_immediate_window(
            "PAL3 native battle AI",
            ImmediateWindowOptions {
                position: Some([
                    (width - 800. * scale) / 2. + left * scale,
                    (height - 600. * scale) / 2. + top * scale,
                ]),
                size: Some([(right - left) * scale, (bottom - top) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                action = skin.ai_window(
                    imm,
                    source,
                    self.ai_toggles,
                    scale,
                    input,
                    &mut self.ai_ok_pressed,
                    &mut self.ai_selector,
                    inspection.as_mut(),
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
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
        ui: &UiManager,
        skin: &BattleUiSkin,
        commands: &BattleCommands,
        scale: f32,
    ) {
        let [width, height] = ui.combat_display_size();
        let [left, top, right, bottom] = super::ui_skin::LINEUP_WINDOW_PANEL;
        let members = std::array::from_fn(|role| {
            commands
                .battle()
                .actor(role)
                .map(|actor| super::ui_skin::LineupMember {
                    formation: actor.formation,
                    movable: commands.battle().can_role_move(role),
                    role_id: actor.role_id,
                })
        });
        let mut swap = None;
        let mut inspection = self.begin_combat_inspection(ui, UiScreenId(6));
        ui.with_immediate_window(
            "PAL3 native battle lineup",
            ImmediateWindowOptions {
                position: Some([
                    (width - 800. * scale) / 2. + left * scale,
                    (height - 600. * scale) / 2. + top * scale,
                ]),
                size: Some([(right - left) * scale, (bottom - top) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                swap = skin.lineup_window(
                    imm,
                    members,
                    scale,
                    &mut self.lineup_drag_role,
                    &mut self.lineup_drag_offset,
                    &mut self.lineup_selected_role,
                    &mut self.lineup_selector,
                    inspection.as_mut(),
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
        if let Some((role, formation)) = swap {
            self.request_lineup_swap(commands, role, formation);
        }
    }

    fn draw_native_protect_window(
        &mut self,
        ui: &UiManager,
        skin: &BattleUiSkin,
        commands: &BattleCommands,
        scale: f32,
        input: spell_selection::SpellMouseInput,
    ) {
        let [width, height] = ui.combat_display_size();
        let [left, top, right, bottom] = super::ui_skin::PROTECT_WINDOW_PANEL;
        let mut action = None;
        let mut inspection = self.begin_combat_inspection(ui, UiScreenId(5));
        ui.with_immediate_window(
            "PAL3 native battle protect",
            ImmediateWindowOptions {
                position: Some([
                    (width - 800. * scale) / 2. + left * scale,
                    (height - 600. * scale) / 2. + top * scale,
                ]),
                size: Some([(right - left) * scale, (bottom - top) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                action = skin.protect_window(
                    imm,
                    commands.battle(),
                    self.protect_choice,
                    scale,
                    input,
                    &mut self.protect_ok_pressed,
                    &mut self.protect_selector,
                    inspection.as_mut(),
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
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

    fn begin_combat_inspection(
        &mut self,
        ui: &UiManager,
        screen: UiScreenId,
    ) -> Option<UiInspectionCollector> {
        std::env::var_os("YAOBOW_UI_INSPECTOR")
            .filter(|value| value == "1")
            .map(|_| {
                self.combat_inspection_frame += 1;
                let [width, height] = ui.combat_display_size();
                UiInspectionCollector::new(
                    screen,
                    self.combat_inspection_frame,
                    UiRect::new(0., 0., width, height),
                    ui.combat_framebuffer_scale(),
                )
            })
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
        ui: &UiManager,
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
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        let canvas = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let panel = spell_selection::panel_for_game(commands.battle().game());
        let origin = [canvas[0] + panel[0] * scale, canvas[1] + panel[1] * scale];
        let delta_time = ui.delta_time();
        if self.skin.is_some() {
            self.spell_panel.get_or_insert_with(|| {
                super::ui_skin::CombatListPanel::for_spells(commands.battle().game())
            });
        }
        let mut inspection = None;
        ui.with_immediate_window(
            "PAL3 battle spells",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([(panel[2] - panel[0]) * scale, (panel[3] - panel[1]) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: self.skin.is_none(),
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                let disabled_tab = commands.battle().disabled_spell_tab();
                let mut hovered_tab = None;
                if let Some(input) = input {
                    // Native PAL3A `CCBMagicWindow::Update` (`0x5116ce..0x51173d`):
                    // Tab/Right increments active magic tab mod 6; Left decrements mod 6.
                    if commands.battle().game() == crate::GameType::PAL3A {
                        if imm.is_key_pressed_no_repeat(UiKey::Tab)
                            || imm.is_key_pressed_no_repeat(UiKey::RightArrow)
                        {
                            let next = (self.spell_tabs[source] + 1) % 6;
                            if self.skin.is_some() {
                                self.audio.push(super::audio_playback::AudioCue {
                                    name: "wa001".into(),
                                });
                            }
                            self.select_spell_tab(commands, &groups, next);
                        }
                        if imm.is_key_pressed_no_repeat(UiKey::LeftArrow) {
                            let prev = (self.spell_tabs[source] + 5) % 6;
                            if self.skin.is_some() {
                                self.audio.push(super::audio_playback::AudioCue {
                                    name: "wa001".into(),
                                });
                            }
                            self.select_spell_tab(commands, &groups, prev);
                        }
                    }
                    if let Some(panel) = &self.spell_panel {
                        hovered_tab = panel.hovered_tab(imm, scale, disabled_tab);
                        if let Some(tab) = hovered_tab.filter(|_| input.clicked) {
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
                            imm.set_cursor_pos([(40. + tab as f32 * 32.) * scale, 27. * scale]);
                            imm.combat_disabled_button(disabled_tab == Some(tab), label);
                            if disabled_tab != Some(tab)
                                && input.clicked
                                && imm.is_item_hovered_overlapped(!imm.combat_want_capture_mouse())
                            {
                                self.select_spell_tab(commands, &groups, tab);
                            }
                        }
                    }
                }
                let list = spell_selection::list_for_game(commands.battle().game());
                let root = imm.window_pos();
                let tab = self.spell_tabs[source];
                let rows = &groups[tab];
                let pointer_enabled = self.native_panel_pointer_enabled(imm, root, panel, scale);
                let mouse = if input.is_some() && pointer_enabled {
                    [
                        ((imm.combat_mouse_pos()[0] - root[0]) / scale - list[0]).floor() as i32,
                        ((imm.combat_mouse_pos()[1] - root[1]) / scale - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                if let Some(input) = input {
                    self.handle_spell_menu_input(
                        imm,
                        commands,
                        tab,
                        rows,
                        keys,
                        input,
                        mouse,
                        &mut canceled,
                        delta_time,
                    );
                }
                if self.skin.is_some() && (canceled || !self.selecting_spell) {
                    return;
                }
                let scroll_pieces = self.spell_scroll[tab].pieces();
                if self.skin.is_some() {
                    inspection = self.begin_combat_inspection(ui, UiScreenId(8));
                    let remaining = rows.get(self.spell_first[tab]..).unwrap_or_default();
                    let visible =
                        &remaining[..remaining.len().min(spell_selection::visible_rows(list))];
                    self.skin.as_ref().unwrap().spell_panel(
                        imm,
                        scale,
                        source,
                        tab,
                        disabled_tab,
                        hovered_tab,
                        self.spell_panel.as_mut().expect("native spell panel"),
                        super::ui_skin::SpellPanelContent {
                            visible,
                            enabled: &self.spell_enabled,
                            selected: self.spell_hover[tab],
                            scroll: &scroll_pieces,
                        },
                        inspection.as_mut(),
                    );
                }
                self.render_spell_menu_rows(
                    imm,
                    commands,
                    tab,
                    rows,
                    root,
                    list,
                    mouse,
                    scale,
                    &scroll_pieces,
                );
            },
        );
        if let Some(inspection) = inspection {
            ui.draw_passive_inspector(&inspection.finish());
        }
        if canceled {
            self.back();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_spell_menu_input(
        &mut self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        tab: usize,
        rows: &[spell_selection::SpellRow],
        keys: [bool; 3],
        input: spell_selection::SpellMouseInput,
        mouse: [i32; 2],
        canceled: &mut bool,
        delta_time: f32,
    ) {
        let game = commands.battle().game();
        let list = spell_selection::list_for_game(game);
        let layout = super::spell_scroll::ScrollLayout::for_list(game, list, 30);
        let scroll_input = self.spell_scroll[tab].update_with_layout(
            layout,
            rows.len(),
            mouse,
            (ui.combat_mouse_wheel() * 120.) as i32,
            input.clicked,
            input.held,
            delta_time,
        );
        if let Some(first) = scroll_input.notification {
            self.notify_spell_scroll(commands, rows, tab, first);
            if self.spell_hover[tab].is_some_and(|row| {
                rows.get(first + row)
                    .is_some_and(|row| self.spell_availability(commands, row.definition.id).is_ok())
            }) {
                *canceled = false;
            }
        }
        if scroll_input.consumed {
            return;
        }
        // Later enabled notifications overwrite the native per-frame mailbox.
        let mut activation = None;
        let hovered = ((0..layout.scroll_left()).contains(&mouse[0])
            && (4..layout.height).contains(&mouse[1]))
        .then(|| ((mouse[1] - 4) / 19) as usize)
        .filter(|&row| {
            row < rows
                .len()
                .saturating_sub(self.spell_first[tab])
                .min(layout.visible_rows)
        });
        if let Some(selected) = hovered {
            let row = &rows[self.spell_first[tab] + selected];
            if self.spell_row_enabled(row.definition.id) && self.spell_hover[tab] != Some(selected)
            {
                *canceled = false;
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
                activation = self
                    .notify_spell_activation(rows[self.spell_first[tab] + selected].definition.id);
                if activation.is_some() {
                    *canceled = false;
                }
            }
        }
        {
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
                    let last_visible = layout.visible_rows.saturating_sub(1);
                    self.spell_hover[tab] = Some(next.min(last_visible));
                    if (!down && next == 0) || (down && next >= last_visible) {
                        let first = self.spell_scroll[tab].keyboard_shift(down);
                        self.notify_spell_scroll(commands, rows, tab, first);
                    }
                    let first = self.spell_first[tab];
                    let selected =
                        (first + self.spell_hover[tab].unwrap()).min(rows.len() - 1) - first;
                    self.spell_hover[tab] = Some(selected);
                    let row = &rows[first + selected];
                    if self.spell_row_enabled(row.definition.id) {
                        if self.spell_availability(commands, row.definition.id).is_ok() {
                            self.spell_description = row.description().to_owned();
                        }
                        activation = None;
                        *canceled = false;
                    }
                }
                if keys[2] {
                    let selected = self.spell_hover[tab].unwrap();
                    if let Some(row) = rows.get(self.spell_first[tab] + selected) {
                        if let Some(spell) = self.notify_spell_activation(row.definition.id) {
                            activation = Some(spell);
                            *canceled = false;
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

    #[allow(clippy::too_many_arguments)]
    fn render_spell_menu_rows(
        &self,
        ui: &ImmediateUi,
        commands: &BattleCommands,
        tab: usize,
        rows: &[spell_selection::SpellRow],
        root: [f32; 2],
        list: [f32; 4],
        mouse: [i32; 2],
        scale: f32,
        scroll_pieces: &[(usize, [i32; 4])],
    ) {
        let first = self.spell_first[tab];
        let visible_rows = spell_selection::visible_rows(list);
        let content_width = (list[2] - list[0] - 16.).max(0.);
        let list_height = (list[3] - list[1]).round() as i32;
        ui.with_clip_rect(
            [root[0] + list[0] * scale, root[1] + list[1] * scale],
            [root[0] + (list[2] - 16.) * scale, root[1] + list[3] * scale],
            false,
            || {
                for (index, row) in rows.iter().skip(first).take(visible_rows).enumerate() {
                    ui.set_cursor_pos([
                        list[0] * scale,
                        (list[1] + 4. + index as f32 * 19.) * scale,
                    ]);
                    let availability = self.spell_availability(commands, row.definition.id);
                    let enabled = self.spell_row_enabled(row.definition.id);
                    ui.with_disabled(!enabled, || {
                        ui.invisible_button(
                            &format!("##spell-{}", row.definition.id),
                            [content_width * scale, 19. * scale],
                        );
                    });
                    let hovered = ui.is_item_hovered_when_disabled()
                        && (0..content_width as i32).contains(&mouse[0])
                        && (4..list_height).contains(&mouse[1]);
                    if self.skin.is_none() {
                        draw_spell_row_text(row, index, enabled, window_row_text(ui, root, scale));
                    }
                    if hovered && !enabled {
                        let mut tooltip = vec![row.description().to_owned()];
                        if let Err(reason) = availability {
                            tooltip.push(format!("Unavailable: {reason:?}"));
                        }
                        ui.combat_tooltip(&tooltip);
                    }
                }
            },
        );
        if self.skin.is_none() {
            for &(image, rect) in scroll_pieces {
                let screen = |point: [i32; 2]| {
                    [
                        root[0] + (list[0] + point[0] as f32) * scale,
                        root[1] + (list[1] + point[1] as f32) * scale,
                    ]
                };
                let min = screen([rect[0], rect[1]]);
                let max = screen([rect[2], rect[3]]);
                ui.draw_rect_filled(
                    min,
                    [max[0] - min[0], max[1] - min[1]],
                    if image < 4 {
                        [0.7, 0.7, 0.7, 1.]
                    } else {
                        [0.3, 0.3, 0.3, 1.]
                    },
                );
            }
        }
        for glyph in spell_selection::description_glyphs_for_game(
            commands.battle().game(),
            &self.spell_description,
        ) {
            draw_spell_text(
                ui,
                glyph.ch.encode_utf8(&mut [0; 4]),
                [
                    root[0] + glyph.position[0] * scale,
                    root[1] + (glyph.position[1] - 16.) * scale,
                ],
                scale,
                [0., 0., 0., 144. / 255.],
            );
        }
    }
}

pub(super) fn draw_item_row_text(
    row: &spell_selection::ItemRow,
    index: usize,
    executable: bool,
    mut draw: impl FnMut(&str, [f32; 2], [f32; 4]),
) {
    let color = if executable {
        [1.; 4]
    } else {
        [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
    };
    for (text, position) in row
        .columns()
        .iter()
        .zip(spell_selection::item_row_text_positions(index))
    {
        draw(text, position, color);
    }
}

pub(super) fn draw_skill_row_text(
    row: &spell_selection::SkillRow<'_>,
    game: crate::GameType,
    index: usize,
    executable: bool,
    mut draw: impl FnMut(&str, [f32; 2], [f32; 4]),
) {
    let color = if executable {
        [230. / 255., 224. / 255., 198. / 255., 1.]
    } else {
        [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
    };
    for (text, position) in
        row.columns()
            .iter()
            .zip(spell_selection::skill_row_text_positions_for_game(
                game, index,
            ))
    {
        draw(text, position, color);
    }
}

pub(super) fn draw_spell_row_text(
    row: &spell_selection::SpellRow<'_>,
    index: usize,
    enabled: bool,
    mut draw: impl FnMut(&str, [f32; 2], [f32; 4]),
) {
    let color = if enabled {
        [5. / 255., 5. / 255., 0., 1.]
    } else {
        [64. / 255., 64. / 255., 60. / 255., 200. / 255.]
    };
    for (text, position) in row
        .columns()
        .iter()
        .zip(spell_selection::row_text_positions(index))
    {
        draw(text, position, color);
    }
}

fn window_row_text<'a>(
    ui: &'a ImmediateUi<'_>,
    root: [f32; 2],
    scale: f32,
) -> impl FnMut(&str, [f32; 2], [f32; 4]) + 'a {
    move |text, [x, y], color| {
        draw_spell_text(
            ui,
            text,
            [root[0] + x * scale, root[1] + y * scale],
            scale,
            color,
        );
    }
}

pub(super) fn draw_spell_text(
    ui: &ImmediateUi<'_>,
    text: &str,
    position: [f32; 2],
    scale: f32,
    color: [f32; 4],
) {
    ui.draw_text_sized(position, 16. * scale, color, text);
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
