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
    spell_description: String,
    spell_scroll: [SpellScroll; 6],
    spell_first: [usize; 6],
    spell_hover: [Option<usize>; 6],
    spell_keys: spell_selection::SpellKeys,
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

    pub(super) fn selected_scene_actors(&self, commands: &BattleCommands) -> [bool; ACTOR_SLOTS] {
        let empty = [false; ACTOR_SLOTS];
        if self.skin.is_none() || self.pending.is_some() {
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
            self.target
        } else {
            self.source
        };
        std::array::from_fn(|slot| {
            selected == Some(slot) && commands.battle().actor(slot).is_some()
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
            .selected_scene_actors(commands)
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
        if self.selecting_target {
            self.selecting_target = false;
            self.target = None;
            self.pending = None;
            self.selecting_spell = self.spell.take().is_some();
            self.spell_description.clear();
            self.spell_scroll = Default::default();
            self.spell_first = Default::default();
            self.spell_hover = Default::default();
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
        self.spell_description.clear();
        self.spell_scroll = Default::default();
        self.spell_first = Default::default();
        self.spell_hover = Default::default();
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
            let selected = self.selected_scene_actors(commands);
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
        let spell_keys = self.spell_keys.update([
            ui.is_key_down(imgui::Key::UpArrow),
            ui.is_key_down(imgui::Key::DownArrow),
            ui.is_key_down(imgui::Key::Enter),
        ]);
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
            self.draw_spell_menu(ui, commands, spell_keys);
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

    fn draw_spell_menu(&mut self, ui: &Ui, commands: &BattleCommands, keys: [bool; 3]) {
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
                if let Some(skin) = &self.skin {
                    if let Some(tab) = skin.spell_panel(ui, scale, self.spell_tabs[source]) {
                        self.spell_tabs[source] = tab;
                        self.spell_description.clear();
                    }
                } else {
                    for (tab, label) in ["水", "火", "雷", "风", "土", "双"].iter().enumerate()
                    {
                        ui.set_cursor_pos([(40. + tab as f32 * 32.) * scale, 27. * scale]);
                        if ui.button(label) {
                            self.spell_tabs[source] = tab;
                            self.spell_description.clear();
                        }
                    }
                }
                let list = spell_selection::LIST;
                let root = ui.window_pos();
                let tab = self.spell_tabs[source];
                let rows = &groups[tab];
                let mouse = if ui.is_window_hovered_with_flags(
                    imgui::WindowHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM,
                ) {
                    [
                        ((ui.io().mouse_pos[0] - root[0]) / scale - list[0]).floor() as i32,
                        ((ui.io().mouse_pos[1] - root[1]) / scale - list[1]).floor() as i32,
                    ]
                } else {
                    [-1, -1]
                };
                let scroll_input = self.spell_scroll[tab].update(
                    rows.len(),
                    mouse,
                    (ui.io().mouse_wheel * 120.) as i32,
                    ui.is_mouse_clicked(imgui::MouseButton::Left),
                    ui.is_mouse_down(imgui::MouseButton::Left),
                    ui.io().delta_time,
                );
                if let Some(first) = scroll_input.notification {
                    self.notify_spell_scroll(commands, rows, tab, first);
                }
                if !scroll_input.consumed {
                    let hovered = ((0..186).contains(&mouse[0]) && (4..97).contains(&mouse[1]))
                        .then(|| ((mouse[1] - 4) / 19) as usize)
                        .filter(|&row| {
                            row < rows.len().saturating_sub(self.spell_first[tab]).min(5)
                        });
                    if let Some(selected) = hovered {
                        let row = &rows[self.spell_first[tab] + selected];
                        if self.spell_availability(commands, row.definition.id).is_ok() {
                            self.spell_hover[tab] = Some(selected);
                            self.spell_description = row.description().to_owned();
                        }
                    } else {
                        self.spell_hover[tab] = None;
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
                                if self.spell_availability(commands, row.definition.id).is_ok() {
                                    self.spell_description = row.description().to_owned();
                                }
                            }
                            if keys[2] {
                                let selected = self.spell_hover[tab].unwrap();
                                if let Some(row) = rows.get(self.spell_first[tab] + selected) {
                                    self.begin_spell(commands, row.definition.id);
                                }
                            }
                        }
                    }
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
                            let _disabled = ui.begin_disabled(availability.is_err());
                            if ui.invisible_button(
                                format!("##spell-{}", row.definition.id),
                                [186. * scale, 19. * scale],
                            ) && (0..186).contains(&mouse[0])
                                && (4..97).contains(&mouse[1])
                            {
                                self.begin_spell(commands, row.definition.id);
                            }
                            let hovered = ui.is_item_hovered_with_flags(
                                imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED,
                            ) && (0..186).contains(&mouse[0])
                                && (4..97).contains(&mouse[1]);
                            let color = if availability.is_err() {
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
                            if hovered && availability.is_err() {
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
                        rows.get(first + row).is_some_and(|row| {
                            self.spell_availability(commands, row.definition.id).is_ok()
                        })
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
    }
}

fn draw_spell_text(text: &str, position: [f32; 2], scale: f32, color: [f32; 4]) {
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
        for (down, expected) in [(false, 3), (true, 2), (false, 2)] {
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
                if expected == 3 && down && panel.skin.is_some() {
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
                panel.draw(context.frame(), &commands, &names);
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
    fn spell_hover_keeps_description_until_tab_or_menu_reentry_without_charging() {
        let (data, commands) = spell_commands();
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
                panel.selected_scene_actors(&commands),
                std::array::from_fn(|slot| slot == 0)
            );
            assert_eq!(panel.spell_tabs[0], 3);
            assert!(panel.begin_spell(&commands, 301));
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
