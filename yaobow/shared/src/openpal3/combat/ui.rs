use std::rc::Rc;

use crate::openpal3::loaders::stats::StatsData;
use imgui::{Condition, ProgressBar, Ui};

use super::{
    battle::AttackError,
    commands::{ActionId, AttackMarkers, BattleCommands, CommandError},
    magic::{SpellError, SpellTargets},
    party_hud::PartyHud,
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
    target: Option<usize>,
    spell_data: Option<Rc<StatsData>>,
    selecting_spell: bool,
    spell: Option<u32>,
    spell_tabs: [usize; 5],
}

impl BattleUi {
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

    pub(super) fn selecting_scene_target(&self) -> bool {
        self.skin.is_some() && self.selecting_target
    }

    pub(super) fn selected_scene_actor(&self) -> Option<usize> {
        if self.skin.is_none() || self.pending.is_some() {
            return None;
        }
        if self.selecting_target {
            self.target
        } else {
            self.source
        }
    }

    pub(super) fn scene_label(
        &self,
        commands: &BattleCommands,
        camera: &radiance::scene::Camera,
        size: [f32; 2],
        anchor: radiance::math::Vec3,
    ) -> Option<(String, [i32; 2])> {
        let slot = self.selected_scene_actor()?;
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
        anchor: radiance::math::Vec3,
    ) {
        if let Some((text, position)) =
            self.scene_label(commands, camera, ui.io().display_size, anchor)
        {
            super::target_label::draw(ui, &text, position);
            if let Some(slot) = self.selected_scene_actor().filter(|&slot| slot >= 5) {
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
        self.source = None;
        self.selecting_target = false;
        self.pending = None;
        self.target = None;
        self.selecting_spell = false;
        self.spell = None;
    }

    fn back(&mut self) {
        if self.selecting_target {
            self.selecting_target = false;
            self.target = None;
            self.pending = None;
            self.selecting_spell = self.spell.take().is_some();
        } else if self.selecting_spell {
            self.selecting_spell = false;
        } else {
            self.cancel();
        }
    }

    pub fn select_source(&mut self, commands: &BattleCommands, source: usize) -> bool {
        if self.pending.is_some()
            || source >= 5
            || !commands.ready_actors().any(|actor| actor == source)
        {
            return false;
        }
        self.source = Some(source);
        self.selecting_target = false;
        self.target = None;
        self.selecting_spell = false;
        self.spell = None;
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

    pub fn open_spells(&mut self, commands: &BattleCommands) -> bool {
        if self.source.is_none()
            || self.pending.is_some()
            || self.spell_data.is_none()
            || commands.battle().party_magic().is_none()
        {
            return false;
        }
        self.selecting_spell = true;
        self.selecting_target = false;
        self.spell = None;
        self.target = None;
        true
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

    pub fn begin_spell(&mut self, commands: &BattleCommands, spell: u32) -> bool {
        if !self.selecting_spell
            || self.pending.is_some()
            || self.spell_availability(commands, spell).is_err()
        {
            return false;
        }
        self.spell = Some(spell);
        self.selecting_spell = false;
        self.selecting_target = true;
        self.target = self.selection_default(commands);
        true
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

    pub fn begin_attack(&mut self, commands: &BattleCommands) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.pending.is_some() || Self::attack_targets(commands, source).is_empty() {
            return false;
        }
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
        if !self.selecting_target || self.pending.is_some() {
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
        if self.pending.is_some() {
            return false;
        }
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
                Self::validate_spell_selection(commands, source, spell, targets, data)?;
                commands.queue_player_spell(source, spell, targets, data)
            }
        }
        .map(Some)
    }

    pub(super) fn take_pending(&mut self) -> Option<BattleUiCommand> {
        let command = self.pending.take()?;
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
    ) {
        self.draw_controls(
            ui,
            commands,
            names,
            actor_idle,
            defend_supported,
            scene_hits,
        );
        if let Some(skin) = &self.skin {
            let mut selected = [false; ACTOR_SLOTS];
            if let Some(slot) = self.selected_scene_actor() {
                selected[slot] = true;
            }
            let markers = self.timeline.markers(commands.battle(), selected, self.now);
            skin.timeline(ui, &self.models, &markers);
        }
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
        if self.source.is_some_and(|source| {
            !actor_idle[source] || !commands.ready_actors().any(|actor| actor == source)
        }) {
            self.cancel();
        }
        if ui.is_key_pressed_no_repeat(imgui::Key::Escape)
            || ui.is_mouse_clicked(imgui::MouseButton::Right)
        {
            self.back();
        }
        if self.selecting_target && self.pending.is_none() {
            if self.target.is_none_or(|target| {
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
                    .is_none()
                } else {
                    Self::validate_attack_selection(commands, self.source.unwrap(), target).is_err()
                }
            }) {
                self.target = self.selection_default(commands);
            }
            if let Some(hits) = scene_hits {
                // Native 4fd3d0 scans ascending slots: the last eligible hit
                // wins, with no depth sort; a miss retains the current target.
                if let Some(target) = self
                    .selection_targets(commands)
                    .into_iter()
                    .rfind(|&slot| hits[slot])
                {
                    self.target = Some(target);
                }
                if ui.is_mouse_clicked(imgui::MouseButton::Left) {
                    if let Some(target) = self.target {
                        self.choose_target(commands, target);
                    }
                }
            }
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
        if self.selecting_spell {
            self.draw_spell_menu(ui, commands);
            return;
        }
        if let Some(skin) = self.skin.clone() {
            if self.source.is_none() {
                return;
            }
            if !self.selecting_target {
                let source = self.source.unwrap();
                let mut enabled = [false; 9];
                enabled[0] =
                    self.pending.is_none() && !Self::attack_targets(commands, source).is_empty();
                enabled[8] = self.pending.is_none() && defend_supported;
                enabled[2] = self.pending.is_none()
                    && self.spell_data.is_some()
                    && commands.battle().party_magic().is_some();
                let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                ui.window("PAL3 native battle commands")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .movable(false)
                    .scroll_bar(false)
                    .bg_alpha(0.)
                    .size([256. * scale, 290. * scale], Condition::Always)
                    .position([width - 12., height - 110. * scale], Condition::Always)
                    .position_pivot([1., 1.])
                    .build(|| {
                        match skin.commands(ui, enabled, scale) {
                            Some(0) => {
                                self.begin_attack(commands);
                            }
                            Some(8) => {
                                self.choose_defend();
                            }
                            Some(2) => {
                                self.open_spells(commands);
                            }
                            _ => {}
                        }
                        ui.set_cursor_pos([12. * scale, 258. * scale]);
                        if ui.button("取消") {
                            self.cancel();
                        }
                    });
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

    fn draw_spell_menu(&mut self, ui: &Ui, commands: &BattleCommands) {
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
            .bg_alpha(if self.skin.is_some() { 0. } else { 1. })
            .position(origin, Condition::Always)
            .size(
                [(panel[2] - panel[0]) * scale, (panel[3] - panel[1]) * scale],
                Condition::Always,
            )
            .build(|| {
                if let Some(skin) = &self.skin {
                    if let Some(tab) = skin.spell_panel(ui, scale, self.spell_tabs[source]) {
                        self.spell_tabs[source] = tab;
                    }
                } else {
                    for (tab, label) in ["水", "火", "雷", "风", "土", "双"].iter().enumerate()
                    {
                        ui.set_cursor_pos([(40. + tab as f32 * 32.) * scale, 27. * scale]);
                        if ui.button(label) {
                            self.spell_tabs[source] = tab;
                        }
                    }
                }
                let list = spell_selection::LIST;
                ui.set_cursor_pos([list[0] * scale, (list[1] + 8.) * scale]);
                ui.child_window(format!(
                    "PAL3 spell rows-{source}-{}",
                    self.spell_tabs[source]
                ))
                .size([
                    (list[2] - list[0]) * scale,
                    (list[3] - list[1] - 8.) * scale,
                ])
                .build(|| {
                    let _spacing = ui.push_style_var(imgui::StyleVar::ItemSpacing([0., 0.]));
                    for row in &groups[self.spell_tabs[source]] {
                        let availability = self.spell_availability(commands, row.definition.id);
                        let start = ui.cursor_screen_pos();
                        let _disabled = ui.begin_disabled(availability.is_err());
                        if ui.invisible_button(
                            format!("##spell-{}", row.definition.id),
                            [183. * scale, 19. * scale],
                        ) {
                            self.begin_spell(commands, row.definition.id);
                        }
                        let hovered = ui.is_item_hovered_with_flags(
                            imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                        );
                        let color = if availability.is_err() {
                            [0.5, 0.5, 0.5, 1.]
                        } else {
                            [1.; 4]
                        };
                        for (text, offset) in row.columns().iter().zip([0., 96., 133.]) {
                            ui.get_window_draw_list().add_text(
                                [start[0] + offset * scale, start[1]],
                                color,
                                text,
                            );
                        }
                        if hovered {
                            ui.tooltip(|| {
                                ui.text(row.description());
                                if let Err(reason) = availability {
                                    ui.text(format!("Unavailable: {reason:?}"));
                                }
                            });
                        }
                    }
                });
            });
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
                    description: "heading$effect".into(),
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
    fn deferred_spell_rechecks_cost_ownership_and_target_mask_atomically() {
        for change in ["mp", "ownership", "invulnerable", "removed", "disabled"] {
            let (data, commands) = spell_commands();
            let mut ui = BattleUi::default();
            ui.enable_player_spells(data);
            assert!(ui.select_source(&commands, 0));
            assert!(ui.open_spells(&commands));
            assert!(ui.begin_spell(&commands, 331));
            assert!(ui.choose_target(&commands, 8));
            let mut actors = std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
            match change {
                "mp" => actors[0].as_mut().unwrap().vitals.current.mp = 19,
                "invulnerable" => actors[8].as_mut().unwrap().vitals.invulnerable = true,
                "removed" => actors[8].as_mut().unwrap().vitals.removed = true,
                "disabled" => actors[8].as_mut().unwrap().vitals.enabled = false,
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
        context
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, true);
        panel.draw_with_actor_idle(
            context.frame(),
            &commands,
            &names,
            [true; ACTOR_SLOTS],
            true,
            Some([false; ACTOR_SLOTS]),
        );
        context.render();
        let id = panel.apply_pending(&mut commands).unwrap().unwrap();
        commands.advance_to(0.).unwrap();
        assert_eq!(commands.melee_presentation_slots(id).unwrap(), (0, 8));
        assert_eq!(commands.battle().actor(8).unwrap().vitals.current.hp, 10000);
        assert!(!panel.is_open());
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
            let wheel = [size[0] - 12. - 256. * scale, size[1] - 400. * scale];
            context
                .io_mut()
                .add_mouse_pos_event([wheel[0] + 25. * scale, wheel[1] + 176. * scale]);
            for down in [false, true, false] {
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                panel.draw(context.frame(), &commands, &names);
                context.render();
            }
            assert!(panel.selecting_spell);
            panel.draw(context.frame(), &commands, &names);
            let draw = context.render();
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
            for point in [[154., 321.], [110., 411.5], [110., 392.5]] {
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
                if point[1] == 411.5 {
                    assert!(panel.selecting_spell, "unsupported row was enabled");
                }
            }
            assert_eq!(panel.spell, Some(331), "{size:?}");
            assert!(panel.selecting_target);
            panel.back();
            assert!(panel.selecting_spell);
            assert_eq!(panel.spell_tabs[0], 3);
            assert!(panel.begin_spell(&commands, 301));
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
            let origin = [size[0] - 12. - 256. * scale, size[1] - 400. * scale];
            let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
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
            for center in [[134., 176.], [76., 179.]] {
                context.io_mut().add_mouse_pos_event([
                    origin[0] + center[0] * scale,
                    origin[1] + center[1] * scale,
                ]);
                for down in [false, true, false] {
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
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.is_open());
            assert!(!panel.selecting_target);
            assert_eq!(panel.target, None);
            assert!(panel.pending.is_none());
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Right, false);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.begin_attack(&commands));
            context.io_mut().add_key_event(imgui::Key::Escape, true);
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(panel.is_open());
            assert!(!panel.selecting_target);
            for _ in 0..3 {
                context.io_mut().delta_time = 0.3;
                panel.draw(context.frame(), &commands, &names);
                context.render();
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
            panel.draw(context.frame(), &commands, &names);
            context.render();
            assert!(!panel.is_open());
            assert!(commands.ready_actors().any(|slot| slot == 0));
        }
    }
}
