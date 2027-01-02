use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::StoreExt;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::{
    GameType,
    openpal3::{asset_manager::AssetManager, loaders::stats::StatsData},
};
use radiance::{
    radiance::UiManager,
    ui::{
        ControlKind, ImmediateUi, ImmediateWindowOptions, UiDrawLayer, UiGameFontSize,
        UiInspectionCollector, UiLayerId, UiMouseButton, UiNode, UiPaintContext, UiRect, UiSurface,
        UiTextureId, UiTree, UiTreeFrame, UiTreeId,
    },
};

use super::{
    battle::BattleState,
    ending_ui::bitmap_uv,
    party_hud::{self, PartyHud},
    resource_feedback::FloatingFeedback,
    spell_name::{self, BannerCaption},
    timeline::ACTOR_SLOTS,
    timeline_hud::{self, TimelineMarker},
    trial_result::{ResultArtwork, TrialResultUi},
    ui::CombatUiRead,
};

#[derive(Default)]
struct CombatPaintSurface;

impl UiSurface for CombatPaintSurface {
    fn dpi_scale(&self) -> f32 {
        1.
    }

    fn delta_time(&self) -> f32 {
        0.
    }

    fn draw_sprite(&self, _: radiance::ui::UiSprite, _: UiRect) {}

    fn draw_texture(&self, _: i32, _: UiRect) {}

    fn clip_rect(&self, _: UiRect, body: &mut dyn FnMut()) {
        body();
    }

    fn text_width(&self, _: f32, _: &str) -> f32 {
        0.
    }

    fn text_height(&self, _: f32, _: f32, _: &str) -> f32 {
        0.
    }

    fn draw_text(&self, _: f32, _: f32, _: f32, _: f32, _: [f32; 4], _: &str) {}
}

const SPELL_BANNER_LABELS: [&str; 2] = ["Party spell banner", "Enemy spell banner"];

pub(super) struct SpellBannerView {
    tree: UiTree,
    surface: CombatPaintSurface,
    captions: [Option<BannerCaption>; 2],
    next_binding: u64,
}

impl SpellBannerView {
    pub(super) fn new(game: GameType) -> Self {
        let rect = native_rect(spell_name::banner_rect_for_game(game).map(|v| v as f32));
        Self {
            tree: UiTree::from_roots(
                SPELL_BANNER_LABELS
                    .into_iter()
                    .enumerate()
                    .map(|(side, name)| {
                        let mut node = UiNode::new(side as u32, name, rect, ControlKind::Static);
                        node.custom_paint = true;
                        node
                    })
                    .collect(),
            ),
            surface: CombatPaintSurface,
            captions: [None, None],
            next_binding: 0,
        }
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        captions: &[Option<BannerCaption>; 2],
        names: [Option<&str>; 2],
    ) -> UiTreeFrame {
        for (side, node) in self.tree.roots_mut().iter_mut().enumerate() {
            node.set_visible(captions[side].is_some());
            if self.captions[side] != captions[side] {
                self.captions[side].clone_from(&captions[side]);
                node.set_binding_key(captions[side].as_ref().map(|_| {
                    self.next_binding += 1;
                    self.next_binding
                }));
                node.name.clear();
                node.name.push_str(SPELL_BANNER_LABELS[side]);
                if let Some(name) = names[side] {
                    node.name.push_str(": ");
                    node.name.push_str(name);
                }
            }
        }
        self.tree.artwork_frame(origin, scale, None, None)
    }
}

struct HudArtwork {
    panels: [ComRc<ISprite>; 2],
    names: [ComRc<ISprite>; 5],
    bars: [ComRc<ISprite>; 4],
    sword: Option<[ComRc<ISprite>; 2]>,
    number: ComRc<ISprite>,
    statuses: [ComRc<ISprite>; super::party_hud::STATUS_ART.len()],
}

#[derive(Clone, Copy)]
enum PartyHudPart {
    Panel,
    Portrait,
    Name,
    Gauge(usize),
    Sword,
    Status(usize),
}

pub(super) struct PartyHudView {
    tree: UiTree,
    surface: CombatPaintSurface,
    parts: Vec<(usize, PartyHudPart)>,
}

impl PartyHudView {
    pub(super) fn new(game: GameType) -> Self {
        let mut parts = Vec::new();
        let mut roots = Vec::new();
        let mut add = |slot, part, label: &str, rect: [i32; 4]| {
            let mut node = UiNode::new(
                parts.len() as u32,
                label,
                native_rect(rect.map(|v| v as f32)),
                ControlKind::Static,
            );
            node.custom_paint = true;
            roots.push(node);
            parts.push((slot, part));
        };
        for slot in 0..4 {
            add(
                slot,
                PartyHudPart::Panel,
                "Party card",
                party_hud::panel_rect(slot),
            );
        }
        for slot in 0..4 {
            add(
                slot,
                PartyHudPart::Portrait,
                "Portrait",
                party_hud::portrait_rect_for_game(game, slot),
            );
            add(
                slot,
                PartyHudPart::Name,
                "Nameplate",
                party_hud::name_rect_for_game(game, slot),
            );
            for (resource, label) in ["HP gauge", "Qi gauge", "MP gauge"].into_iter().enumerate() {
                add(
                    slot,
                    PartyHudPart::Gauge(resource),
                    label,
                    party_hud::gauge_rect_for_game(game, slot, resource),
                );
            }
            if game == GameType::PAL3 {
                add(
                    slot,
                    PartyHudPart::Sword,
                    "Magic Sword gauge",
                    [12, 508, 42, 594],
                );
            }
        }
        for slot in 0..4 {
            for (index, (_, label, ..)) in party_hud::STATUS_ART.into_iter().enumerate() {
                add(
                    slot,
                    PartyHudPart::Status(index),
                    label,
                    party_hud::status_rect(slot, index),
                );
            }
        }
        Self {
            tree: UiTree::from_roots(roots),
            surface: CombatPaintSurface,
            parts,
        }
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        hud: &PartyHud,
        battle: &BattleState,
        enabled: [bool; 5],
        has_sword: bool,
    ) -> UiTreeFrame {
        let actors = std::array::from_fn::<_, 4, _>(|slot| {
            hud.rows.get(slot).and_then(|row| battle.actor(row.role))
        });
        let statuses = actors.map(|actor| actor.map(party_hud::status_icons));
        for (node, &(slot, part)) in self.tree.roots_mut().iter_mut().zip(&self.parts) {
            let role = hud.rows.get(slot).map(|row| row.role);
            node.set_binding_key(role.map(|role| role as u64));
            node.set_visible(match part {
                PartyHudPart::Panel => role.is_some(),
                PartyHudPart::Sword => has_sword && role == Some(0) && actors[slot].is_some(),
                PartyHudPart::Status(index) => statuses[slot].is_some_and(|icons| icons[index]),
                _ => actors[slot].is_some(),
            });
            if matches!(part, PartyHudPart::Portrait) {
                node.set_enabled(role.is_some_and(|role| enabled[role]));
            }
        }
        self.tree.artwork_frame(origin, scale, None, None)
    }
}

pub(super) struct SceneLabelView {
    tree: UiTree,
    surface: CombatPaintSurface,
}

impl SceneLabelView {
    pub(super) fn new() -> Self {
        let nodes = std::iter::once("").chain(party_hud::STATUS_ART.map(|(_, name, ..)| name));
        Self {
            tree: UiTree::from_roots(
                nodes
                    .enumerate()
                    .map(|(index, name)| {
                        let mut node =
                            UiNode::new(index as u32, name, UiRect::default(), ControlKind::Static);
                        node.custom_paint = true;
                        node
                    })
                    .collect(),
            ),
            surface: CombatPaintSurface,
        }
    }

    fn prepare(
        &mut self,
        slot: usize,
        text: &str,
        baseline: [i32; 2],
        scale: f32,
        enemy: Option<&super::battle::PhysicalActor>,
    ) -> UiTreeFrame {
        let (label, icons) = self.tree.roots_mut().split_first_mut().unwrap();
        label.set_visible(!text.is_empty());
        label.set_binding_key(Some(slot as u64));
        if label.name != text {
            label.name.clear();
            label.name.push_str(text);
        }
        label.rect = super::target_label::bounds(text, baseline, scale);
        let rects = enemy.map(|actor| super::target_label::status_rects(actor, baseline));
        for (index, node) in icons.iter_mut().enumerate() {
            let rect = rects.as_ref().and_then(|rects| rects[index]);
            node.set_visible(rect.is_some());
            node.set_binding_key(Some(slot as u64));
            if let Some(rect) = rect {
                node.rect = native_rect(rect.map(|v| v as f32));
            }
        }
        // Labels and status icons are already laid out in viewport pixels.
        self.tree.artwork_frame([0.; 2], 1., None, None)
    }
}

pub(super) const WORLD_HUD_LAYER: UiLayerId = UiLayerId(3);
pub(super) const WORLD_HUD_LAYER_NAME: &str = "World HUD";

pub(super) struct FloatingFeedbackView {
    trees: HashMap<usize, UiTree>,
    surface: CombatPaintSurface,
}

impl FloatingFeedbackView {
    pub(super) fn new() -> Self {
        Self {
            trees: HashMap::new(),
            surface: CombatPaintSurface,
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &UiManager,
        draws: &[FloatingFeedback],
        mut inspection: Option<&mut UiInspectionCollector>,
    ) {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. || !width.is_finite() || !height.is_finite() {
            return;
        }
        let font_size = (24. * scale).max(1.);
        ui.with_game_font(UiGameFontSize::LARGE, || {
            for draw in draws {
                if draw.color >> 24 == 0 || draw.text.is_empty() {
                    continue;
                }
                let x = ((f64::from(draw.position[0]) + 1.) * f64::from(width) * 0.5) as f32;
                let y = ((1. - f64::from(draw.position[1])) * f64::from(height) * 0.5) as f32;
                if !x.is_finite() || !y.is_finite() {
                    continue;
                }
                let tree = self.trees.entry(draw.group.slot).or_insert_with(|| {
                    let mut node = UiNode::new(0, "", UiRect::default(), ControlKind::Static);
                    node.custom_paint = true;
                    UiTree::from_node(node)
                });
                let node = tree.root_mut();
                let binding = Some(u64::from(draw.group.generation));
                if node.binding_key() != binding {
                    node.set_binding_key(binding);
                    node.name = format!("Floating feedback: {}", draw.text);
                }
                let size = ui.calc_text_size_at(&draw.text, font_size);
                node.rect = UiRect::new(0., 0., size[0], size[1]);
                let frame = tree.artwork_frame([x, y], 1., None, None);
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    let rect = ctx.bounds;
                    ui.draw_layer_text(
                        UiDrawLayer::Background,
                        [rect.x, rect.y],
                        font_size,
                        0.,
                        rgba_f32(draw.color),
                        &draw.text,
                    );
                };
                if let Some(inspection) = inspection.as_deref_mut() {
                    let layer =
                        inspection.ensure_layer(WORLD_HUD_LAYER, WORLD_HUD_LAYER_NAME, false);
                    // Speech uses tree 0; actor labels use trees 1 through ACTOR_SLOTS.
                    let id = UiTreeId((1 + ACTOR_SLOTS + draw.group.slot) as u64);
                    inspection.layer_mut(layer).present_tree(
                        id,
                        &self.surface,
                        tree,
                        &frame,
                        Some(&painter),
                    );
                } else {
                    tree.paint_frame_with(&self.surface, &frame, &painter);
                }
            }
        });
    }
}

/// Native `CBUI::Create` (0x517970..0x5179fe) `ui/combat/dialog.tga` (ID `0x400`, `CBUI +0x438`)
/// and `CBDisplayChain` speech bubble display procedure (0x4fe290..0x4fe52f).
pub(super) const DIALOG_BUBBLE_SIZE: [f32; 2] = [256., 128.];
pub(super) const DIALOG_BUBBLE_OFFSET: [f32; 2] = [-184., -112.];
pub(super) const DIALOG_BUBBLE_TEXT_INSET: [f32; 2] = [5., 63.];
pub(super) const DIALOG_BUBBLE_WRAP_WIDTH: f32 = 190.;
pub(super) const DIALOG_BUBBLE_COLOR_RGB: [u8; 3] = [0x32, 0xff, 0xff];
#[allow(dead_code)]
pub(super) const DIALOG_BUBBLE_DURATION: f32 = 2.0;

pub(super) struct SpeechBubbleView {
    tree: UiTree,
    surface: CombatPaintSurface,
    message_id: u64,
}

impl SpeechBubbleView {
    pub(super) fn new() -> Self {
        let mut node = UiNode::new(
            0,
            "Speech bubble",
            UiRect::new(0., 0., DIALOG_BUBBLE_SIZE[0], DIALOG_BUBBLE_SIZE[1]),
            ControlKind::Static,
        );
        node.custom_paint = true;
        Self {
            tree: UiTree::from_node(node),
            surface: CombatPaintSurface,
            message_id: 0,
        }
    }

    pub(super) fn bind_message(&mut self, text: &str) {
        self.message_id += 1;
        let node = self.tree.root_mut();
        node.set_binding_key(Some(self.message_id));
        node.name.clear();
        node.name.push_str("Speech bubble: ");
        node.name.push_str(text);
    }

    fn prepare(&self, anchor: [f32; 2], jitter_x: i32, scale: f32) -> Option<UiTreeFrame> {
        let x = anchor[0] + (DIALOG_BUBBLE_OFFSET[0] + jitter_x as f32) * scale;
        let y = anchor[1] + DIALOG_BUBBLE_OFFSET[1] * scale;
        (x.is_finite() && y.is_finite()).then(|| self.tree.artwork_frame([x, y], scale, None, None))
    }
}

struct TimelineArtwork {
    background: ComRc<ISprite>,
    markers: HashMap<String, ComRc<ISprite>>,
}

pub(super) struct TimelineTrack {
    tree: UiTree,
    surface: CombatPaintSurface,
}

impl TimelineTrack {
    pub(super) fn new(game: GameType) -> Self {
        let node = |id, name: &str, rect| {
            let mut node = UiNode::new(id, name, rect, ControlKind::Static);
            node.custom_paint = true;
            node
        };
        let background = node(
            0,
            "Initiative track",
            native_rect(timeline_hud::background_rect_for_game(game).map(|v| v as f32)),
        );
        let markers = (0..ACTOR_SLOTS).map(|slot| {
            let name = if slot < 5 {
                format!("Party marker {}", slot + 1)
            } else {
                format!("Enemy marker {}", slot - 4)
            };
            node(slot as u32 + 1, &name, UiRect::default())
        });
        Self {
            tree: UiTree::from_roots(std::iter::once(background).chain(markers).collect()),
            surface: CombatPaintSurface,
        }
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        markers: impl Iterator<Item = (usize, [i32; 4])>,
    ) -> UiTreeFrame {
        let mut layout = [None; ACTOR_SLOTS];
        for (index, (slot, rect)) in markers.enumerate() {
            layout[slot] = Some((index, native_rect(rect.map(|v| v as f32))));
        }
        let roots = &mut self.tree.roots_mut()[1..];
        for node in roots.iter_mut() {
            let entry = layout[node.id as usize - 1];
            node.set_visible(entry.is_some());
            if let Some((_, rect)) = entry {
                node.rect = rect;
            }
        }
        // Native selection raises a marker without changing its actor identity.
        roots.sort_unstable_by_key(|node| {
            layout[node.id as usize - 1].map_or(ACTOR_SLOTS, |(order, _)| order)
        });
        self.tree.artwork_frame(origin, scale, None, None)
    }
}

/// Native PAL3A `0x5ebeb4..0x5ebec4` (`0x50cad0..0x50cb14`):
/// Five-Spirit Arena Element badge rect `(x=744, y=81, w=45, h=60)`.
pub(super) const FIVE_LINEUP_BADGE_RECT: [f32; 4] = [744., 81., 789., 141.];

/// Native PAL3A `0x50b63f..0x50b689`, `0x5ec2b4..0x5ec2bc`:
/// Five-Spirit Wheel (`五灵轮`, `wll.tga`) panel rect `(x=710, y=0, w=90, h=140)`.
pub(super) const FIVE_WHEEL_PANEL_RECT: [f32; 4] = [710., 0., 800., 140.];

/// Native PAL3A `0x513970..0x513b35`, `0x5ec2c0..0x5ec308`:
/// Five-Spirit Wheel petal button rects (`0x220..=0x224`, `wt4..wt0`) relative to `FIVE_WHEEL_PANEL_RECT`.
pub(super) const FIVE_WHEEL_PETAL_RECTS: [[f32; 4]; 5] = [
    [12., 0., 40., 45.],
    [22., 2., 54., 51.],
    [32., 12., 78., 58.],
    [43., 34., 89., 66.],
    [45., 52., 92., 81.],
];

/// Native PAL3A `0x513b4f..0x513b92`, `0x5ec30c..0x5ec318`:
/// Five-Spirit Wheel center Transform button (`0x225`, `bs`/`unbs.tga`) relative to `FIVE_WHEEL_PANEL_RECT`.
pub(super) const FIVE_WHEEL_TRANSFORM_RECT: [f32; 4] = [8., 45., 45., 84.];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FiveWheelAction {
    Petal(usize),
    Transform,
}

pub(super) struct FiveSpiritHud {
    wheel: UiTree,
    badge: UiTree,
    surface: CombatPaintSurface,
}

struct FiveWheelFrame {
    tree: UiTreeFrame,
    states: [usize; 6],
    hovered_action: Option<FiveWheelAction>,
}

impl FiveSpiritHud {
    pub(super) fn new() -> Self {
        let node = |id, name: &str, rect, kind| {
            let mut node = UiNode::new(id, name, native_rect(rect), kind);
            node.custom_paint = true;
            node
        };
        let [left, top, ..] = FIVE_WHEEL_PANEL_RECT;
        let button = |index, name: &str, [l, t, r, b]: [f32; 4]| {
            node(
                index,
                name,
                [left + l, top + t, left + r, top + b],
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            )
        };
        let mut wheel = vec![node(
            0,
            "Five-Spirit Wheel",
            FIVE_WHEEL_PANEL_RECT,
            ControlKind::Static,
        )];
        for (index, rect) in FIVE_WHEEL_PETAL_RECTS.into_iter().enumerate() {
            wheel.push(button(
                index as u32 + 1,
                &format!("Petal {}", index + 1),
                rect,
            ));
        }
        wheel.push(button(6, "Transform", FIVE_WHEEL_TRANSFORM_RECT));
        Self {
            wheel: UiTree::from_roots(wheel),
            badge: UiTree::from_roots(vec![node(
                0,
                "Arena element",
                FIVE_LINEUP_BADGE_RECT,
                ControlKind::Static,
            )]),
            surface: CombatPaintSurface,
        }
    }

    fn prepare_wheel(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        stages: [u8; 5],
        transform_level: u8,
        source: Option<usize>,
        mouse: [f32; 2],
        mouse_down: bool,
    ) -> FiveWheelFrame {
        let mut states = [0; 6];
        let mut hovered = None;
        for (index, node) in self.wheel.roots_mut()[1..].iter_mut().enumerate() {
            let enabled = source.is_some()
                && if index == 5 {
                    transform_level > 0
                } else {
                    stages[index] >= 3
                };
            node.set_enabled(enabled);
            node.set_binding_key(source.map(|slot| slot as u64));
            let [l, t, r, b] = combat_canvas_rect(node.rect, origin, scale);
            // Every enabled overlap paints its own hover; only the last wins dispatch.
            if enabled && mouse[0] >= l && mouse[0] <= r && mouse[1] >= t && mouse[1] <= b {
                hovered = Some(node.id);
                states[index] = if mouse_down { 2 } else { 1 };
            } else if !enabled && index < 5 {
                states[index] = stages[index].min(2) as usize;
            }
        }
        FiveWheelFrame {
            tree: self
                .wheel
                .artwork_frame(origin, scale, hovered, hovered.filter(|_| mouse_down)),
            states,
            hovered_action: hovered.map(|id| {
                if id == 6 {
                    FiveWheelAction::Transform
                } else {
                    FiveWheelAction::Petal(id as usize - 1)
                }
            }),
        }
    }

    fn present(
        &self,
        id: UiTreeId,
        tree: &UiTree,
        frame: &UiTreeFrame,
        painter: &radiance::ui::UiPainter<'_>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if let Some(inspection) = inspection {
            let layer = inspection.ensure_layer(UiLayerId(4), "Five-Spirit HUD", false);
            inspection
                .layer_mut(layer)
                .present_tree(id, &self.surface, tree, frame, Some(painter));
        } else {
            tree.paint_frame_with(&self.surface, frame, painter);
        }
    }
}

fn combat_canvas_rect(rect: UiRect, origin: [f32; 2], scale: f32) -> [f32; 4] {
    [
        origin[0] + rect.x * scale,
        origin[1] + rect.y * scale,
        origin[0] + (rect.x + rect.width) * scale,
        origin[1] + (rect.y + rect.height) * scale,
    ]
}

/// Native PAL3A `0x5ec31c..0x5ec320`: `ImbibeNimbus0..4.tga` orb size (`32 x 32`).
pub(super) const IMBIBE_ORB_SIZE: f32 = 32.0;

/// Native PAL3A `0x50e576..0x50ec60`: flying Five-Spirit absorption orb (`ImbibeNimbus0..4.tga`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ImbibeOrb {
    pub slot: usize,
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub accel: f32,
}

impl ImbibeOrb {
    /// Native `0x50e7ec`: absolute 800×600 target rect for wheel petal `slot` (`0..=4`).
    pub(super) fn petal_rect(slot: usize) -> [f32; 4] {
        let [pl, pt, _, _] = FIVE_WHEEL_PANEL_RECT;
        let [l, t, r, b] = FIVE_WHEEL_PETAL_RECTS[slot.min(4)];
        [pl + l, pt + t, pl + r, pt + b]
    }

    /// Native `0x50e576..0x50e63a` & `0x4f2d52..0x4f2d83`:
    /// initializes unit velocity toward petal center with base acceleration `3.06`
    /// (`[0x55e5b0]`) and deterministic `0.1` (`[0x558678]`) spread for subsequent orbs.
    pub(super) fn spawn(slot: usize, start: [f32; 2], orb_index: usize) -> Self {
        let slot = slot.min(4);
        let [l, t, r, b] = Self::petal_rect(slot);
        let target = [(l + r) * 0.5, (t + b) * 0.5];
        let dx = target[0] - start[0];
        let dy = target[1] - start[1];
        let len = (dx * dx + dy * dy).sqrt();
        let vel = if len > f32::EPSILON {
            [dx / len, dy / len]
        } else {
            [1.0, 0.0]
        };
        let accel = if orb_index == 0 {
            3.06
        } else {
            let jitter = ((orb_index.wrapping_mul(7) % 20) as i32) - 10;
            3.06 + jitter as f32 * 0.1
        };
        Self {
            slot,
            pos: start,
            vel,
            accel,
        }
    }

    /// Native `0x50eae5..0x50ebd3` & `0x50e6cc`: advances orb position/velocity and
    /// returns `true` once its center enters the target petal rect or crosses its right edge.
    pub(super) fn step(&mut self, delta_sec: f32) -> bool {
        if !delta_sec.is_finite() || delta_sec <= 0.0 {
            return false;
        }
        let step_frames = delta_sec * 60.0;
        self.pos[0] += self.vel[0] * step_frames;
        self.pos[1] += self.vel[1] * step_frames;
        self.vel[0] += self.vel[0] * self.accel * delta_sec;
        self.vel[1] += self.vel[1] * self.accel * delta_sec;

        let [l, t, r, b] = Self::petal_rect(self.slot);
        let cx = self.pos[0] + (r - l) * 0.5;
        let cy = self.pos[1] + (b - t) * 0.5;
        (cx >= l && cx <= r && cy >= t && cy <= b) || cx > r
    }
}

struct ImbibeFlight {
    id: UiTreeId,
    orb: ImbibeOrb,
    tree: UiTree,
}

impl ImbibeFlight {
    fn prepare(&mut self, origin: [f32; 2], scale: f32) -> UiTreeFrame {
        let [x, y] = self.orb.pos;
        self.tree.root_mut().rect = UiRect::new(x, y, IMBIBE_ORB_SIZE, IMBIBE_ORB_SIZE);
        self.tree.artwork_frame(origin, scale, None, None)
    }
}

pub(super) struct ImbibeOverlay {
    flights: Vec<ImbibeFlight>,
    next_id: u64,
    surface: CombatPaintSurface,
}

impl ImbibeOverlay {
    pub(super) fn new() -> Self {
        Self {
            flights: Vec::new(),
            next_id: 1,
            surface: CombatPaintSurface,
        }
    }

    pub(super) fn push(&mut self, orb: ImbibeOrb) {
        let mut node = UiNode::new(0, "Absorption orb", UiRect::default(), ControlKind::Static);
        node.set_binding_key(Some(orb.slot as u64));
        node.custom_paint = true;
        self.flights.push(ImbibeFlight {
            id: UiTreeId(self.next_id),
            orb,
            tree: UiTree::from_roots(vec![node]),
        });
        self.next_id += 1;
    }

    pub(super) fn advance(&mut self, delta_sec: f32) {
        self.flights
            .retain_mut(|flight| !flight.orb.step(delta_sec));
    }
}

struct FiveWheelArtwork {
    panel: ComRc<ISprite>,
    petals_disabled: [[ComRc<ISprite>; 3]; 5],
    petals_enabled: [[ComRc<ISprite>; 3]; 5],
    transform_disabled: ComRc<ISprite>,
    transform_enabled: [ComRc<ISprite>; 3],
    imbibe_orbs: [ComRc<ISprite>; 5],
}

struct SpellArtwork {
    panel: ComRc<ISprite>,
    skill_panel: ComRc<ISprite>,
    item_panel: ComRc<ISprite>,
    tabs: [[ComRc<ISprite>; 2]; 6],
    disabled_tabs: [Option<ComRc<ISprite>>; 5],
    item_tabs: [[ComRc<ISprite>; 2]; 3],
    scroll: [ComRc<ISprite>; 10],
    selection: ComRc<ISprite>,
}

const LIST_PANEL: u32 = 0;
const LIST_TAB_START: u32 = 1;
const LIST_SCROLL_PARTS: [&str; 3] = ["Scroll up", "Scroll down", "Scroll thumb"];

pub(super) struct CombatListPanel {
    tree: UiTree,
    surface: CombatPaintSurface,
    list: [f32; 4],
    row_start: usize,
}

#[derive(Default)]
pub(super) struct SpellPanelContent<'a> {
    pub visible: &'a [super::spell_selection::SpellRow<'a>],
    pub enabled: &'a [u32],
    pub selected: Option<usize>,
    pub scroll: &'a [(usize, [i32; 4])],
}

impl CombatListPanel {
    pub(super) fn for_spells(game: GameType) -> Self {
        Self::new_list(
            "Spell panel",
            super::spell_selection::panel_for_game(game),
            super::spell_selection::list_for_game(game),
            super::spell_selection::TABS
                .into_iter()
                .enumerate()
                .map(|(tab, name)| (name, UiRect::new(40. + tab as f32 * 32., 27., 32., 32.))),
        )
    }

    pub(super) fn for_skills(game: GameType) -> Self {
        Self::new_list(
            "Skill panel",
            super::spell_selection::SKILL_PANEL,
            super::spell_selection::skill_list_for_game(game),
            std::iter::empty(),
        )
    }

    pub(super) fn for_items(game: GameType) -> Self {
        Self::new_list(
            "Item panel",
            super::spell_selection::item_panel_for_game(game),
            super::spell_selection::item_list_for_game(game),
            super::spell_selection::ITEM_TABS
                .into_iter()
                .zip(super::spell_selection::ITEM_TAB_RECTS.map(native_rect)),
        )
    }

    fn new_list<'a>(
        name: &str,
        panel_rect: [f32; 4],
        list: [f32; 4],
        tabs: impl ExactSizeIterator<Item = (&'a str, UiRect)>,
    ) -> Self {
        let [left, top, right, bottom] = panel_rect;
        let mut panel = UiNode::new(
            LIST_PANEL,
            name,
            UiRect::new(0., 0., right - left, bottom - top),
            ControlKind::Static,
        );
        panel.custom_paint = true;
        let row_start = LIST_TAB_START as usize + tabs.len();
        let tabs = tabs.enumerate().map(|(tab, (name, rect))| {
            let mut node = UiNode::new(
                LIST_TAB_START + tab as u32,
                name,
                rect,
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            );
            node.custom_paint = true;
            node
        });
        let row_count = super::spell_selection::visible_rows(list);
        let rows = (0..row_count).map(|row| {
            let top = list[1] + 4. + row as f32 * 19.;
            let rect = UiRect::new(
                list[0],
                top,
                list[2] - list[0] - 16.,
                (list[3] - top).min(19.),
            );
            let mut node = UiNode::new(
                (row_start + row) as u32,
                "",
                rect,
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            );
            node.custom_paint = true;
            node.set_visible(false);
            node
        });
        let scrollbar = LIST_SCROLL_PARTS
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let mut node = UiNode::new(
                    (row_start + row_count + index) as u32,
                    name,
                    UiRect::default(),
                    ControlKind::Static,
                );
                node.custom_paint = true;
                node.set_visible(false);
                node
            });
        Self {
            tree: UiTree::from_roots(
                std::iter::once(panel)
                    .chain(tabs)
                    .chain(rows)
                    .chain(scrollbar)
                    .collect(),
            ),
            surface: CombatPaintSurface,
            list,
            row_start,
        }
    }

    pub(super) fn hovered_tab(
        &self,
        ui: &ImmediateUi,
        scale: f32,
        disabled_tab: Option<usize>,
    ) -> Option<usize> {
        let mut hovered = None;
        for (tab, node) in self.tree.roots()[LIST_TAB_START as usize..self.row_start]
            .iter()
            .enumerate()
        {
            let rect = node.rect;
            ui.set_cursor_pos([rect.x * scale, rect.y * scale]);
            ui.invisible_button(
                &format!("##spell-tab-{}", node.name),
                [rect.width * scale, rect.height * scale],
            );
            if disabled_tab != Some(tab)
                && ui.is_item_hovered_overlapped(!ui.combat_want_capture_mouse())
            {
                hovered = Some(tab);
            }
        }
        hovered
    }

    pub(super) fn tab_at(&self, point: [f32; 2]) -> Option<usize> {
        self.tree.roots()[LIST_TAB_START as usize..self.row_start]
            .iter()
            .position(|node| {
                let rect = node.rect;
                point[0] >= rect.x
                    && point[0] < rect.x + rect.width
                    && point[1] >= rect.y
                    && point[1] < rect.y + rect.height
            })
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        source: usize,
        selected: usize,
        disabled: Option<usize>,
        hovered: Option<usize>,
    ) -> UiTreeFrame {
        for (tab, node) in self.tree.roots_mut()[LIST_TAB_START as usize..self.row_start]
            .iter_mut()
            .enumerate()
        {
            node.set_binding_key(Some(source as u64));
            node.set_enabled(disabled != Some(tab));
            node.set_selected(selected == tab);
        }
        self.tree.artwork_frame(
            origin,
            scale,
            hovered
                .filter(|tab| Some(*tab) != disabled)
                .map(|tab| LIST_TAB_START + tab as u32),
            None,
        )
    }

    fn scroll_start(&self) -> usize {
        self.tree.roots().len() - LIST_SCROLL_PARTS.len()
    }

    fn bind_content(&mut self, source: usize, tab: usize, content: &SpellPanelContent<'_>) {
        self.bind_list(
            source,
            tab,
            content.visible.iter().map(|row| {
                let id = row.definition.id;
                (
                    id,
                    row.definition.name.as_str(),
                    content.enabled.contains(&id),
                )
            }),
            content.selected.filter(|&row| {
                content
                    .visible
                    .get(row)
                    .is_some_and(|row| content.enabled.contains(&row.definition.id))
            }),
            content.scroll,
        );
    }

    fn bind_list<'a>(
        &mut self,
        source: usize,
        tab: usize,
        mut rows: impl Iterator<Item = (u32, &'a str, bool)>,
        selected: Option<usize>,
        scroll: &[(usize, [i32; 4])],
    ) {
        let scroll_start = self.scroll_start();
        let nodes = self.tree.roots_mut();
        for (index, node) in nodes[self.row_start..scroll_start].iter_mut().enumerate() {
            let Some((id, name, enabled)) = rows.next() else {
                node.set_visible(false);
                node.set_binding_key(None);
                continue;
            };
            node.set_visible(true);
            node.set_binding_key(Some(((source as u64) << 32) | u64::from(id)));
            if node.name != name {
                node.name.clear();
                node.name.push_str(name);
            }
            node.set_enabled(enabled);
            node.set_selected(selected == Some(index));
        }
        for (index, node) in nodes[scroll_start..].iter_mut().enumerate() {
            let piece = scroll.get(index);
            node.set_visible(piece.is_some());
            node.set_binding_key(piece.map(|_| ((source as u64) << 32) | tab as u64));
            if let Some((_, [left, top, right, bottom])) = piece {
                node.rect = UiRect::new(
                    self.list[0] + *left as f32,
                    self.list[1] + *top as f32,
                    (right - left) as f32,
                    (bottom - top) as f32,
                );
            }
        }
    }
}

struct AiWindowArtwork {
    background: ComRc<ISprite>,
    names: [ComRc<ISprite>; 5],
    toggles: [[ComRc<ISprite>; 2]; 6],
    ok: [ComRc<ISprite>; 3],
}

struct LineupWindowArtwork {
    background: ComRc<ISprite>,
    roles: [[ComRc<ISprite>; 2]; 5],
}

struct ProtectWindowArtwork {
    background: ComRc<ISprite>,
    bar_back: ComRc<ISprite>,
    bar_fill: ComRc<ISprite>,
    bar_ball: ComRc<ISprite>,
    roles: Vec<(usize, [ComRc<ISprite>; 3])>,
    ok: [ComRc<ISprite>; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AiWindowAction {
    Toggle(usize),
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtectWindowAction {
    Toggle(usize),
    Confirm,
}

/// Native 0x517c43 (`CBAIWindow`) screen rect on the 800x600 canvas.
pub(super) const AI_WINDOW_PANEL: [f32; 4] = [14., 316., 172., 474.];
const AI_NAMEPLATE_RECT: [f32; 4] = [57., 31., 95., 47.];
/// Native PAL3A `0x51218e..0x5121bf` (`0x5ec0fc..0x5ec108`): `49x16` at `(57, 31)` for 3-char names.
const AI_NAMEPLATE_RECT_PAL3A: [f32; 4] = [57., 31., 106., 47.];

pub(super) fn ai_nameplate_rect(game: GameType) -> [f32; 4] {
    if game == GameType::PAL3A {
        AI_NAMEPLATE_RECT_PAL3A
    } else {
        AI_NAMEPLATE_RECT
    }
}
/// Native 0x51b32b..0x51b450 toggle rects relative to `AI_WINDOW_PANEL`
/// (`0xd6` attack, `0xd7` item, `0xd8` skill, `0xd9` magic, `0xda` affirmative, `0xdb` ai).
pub(super) const AI_TOGGLE_RECTS: [[f32; 4]; 6] = [
    [7., 48., 80., 73.],
    [78., 48., 151., 73.],
    [7., 73., 80., 98.],
    [78., 73., 151., 98.],
    [7., 98., 80., 123.],
    [78., 98., 151., 123.],
];
/// Native 0x51b49d (`0xdc` ok) rect relative to `AI_WINDOW_PANEL`.
pub(super) const AI_OK_RECT: [f32; 4] = [35., 127., 127., 153.];
const AI_BACKGROUND: u32 = 0;
const AI_NAMEPLATE: u32 = 1;
const AI_TOGGLE_START: u32 = 2;
const AI_OK: u32 = AI_TOGGLE_START + AI_TOGGLE_RECTS.len() as u32;

pub(super) struct AiSelector {
    tree: UiTree,
    surface: CombatPaintSurface,
}

impl AiSelector {
    fn new(game: GameType) -> Self {
        let node = |id, name, rect, kind| {
            let mut node = UiNode::new(id, name, native_rect(rect), kind);
            node.custom_paint = true;
            node
        };
        let mut roots = vec![
            node(
                AI_BACKGROUND,
                "AI tactics",
                [0., 0., 158., 158.],
                ControlKind::Static,
            ),
            node(
                AI_NAMEPLATE,
                "Tactics actor",
                ai_nameplate_rect(game),
                ControlKind::Static,
            ),
        ];
        let names = [
            "Attack",
            "Items",
            "Skills",
            "Spells",
            "Aggressive",
            "AI enabled",
        ];
        for (index, (rect, name)) in AI_TOGGLE_RECTS.into_iter().zip(names).enumerate() {
            roots.push(node(
                AI_TOGGLE_START + index as u32,
                name,
                rect,
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            ));
        }
        roots.push(node(
            AI_OK,
            "Confirm tactics",
            AI_OK_RECT,
            ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            },
        ));
        Self {
            tree: UiTree::from_roots(roots),
            surface: CombatPaintSurface,
        }
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        role_slot: usize,
        toggles: [bool; 6],
        hovered: impl Fn(UiRect) -> bool,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
    ) -> (UiTreeFrame, Option<AiWindowAction>) {
        let nameplate = self.tree.node_mut(AI_NAMEPLATE).expect("AI nameplate");
        nameplate.set_visible(role_slot < 5);
        nameplate.set_binding_key(Some(role_slot as u64));
        let mut hovered_node = None;
        for (index, selected) in toggles.into_iter().enumerate() {
            let id = AI_TOGGLE_START + index as u32;
            let toggle = self.tree.node_mut(id).expect("AI tactics toggle");
            toggle.set_binding_key(Some(role_slot as u64));
            toggle.set_selected(selected);
            if hovered_node.is_none() && hovered(toggle.rect.scaled(origin, scale)) {
                hovered_node = Some(id);
            }
        }
        let ok = self.tree.node_mut(AI_OK).expect("AI tactics confirmation");
        ok.set_binding_key(Some(role_slot as u64));
        let ok_hovered = hovered(ok.rect.scaled(origin, scale));
        let confirmed = selector_confirmed(ok_hovered, input, ok_pressed);
        let action = hovered_node
            .filter(|_| input.clicked)
            .map(|id| AiWindowAction::Toggle((id - AI_TOGGLE_START) as usize))
            .or_else(|| confirmed.then_some(AiWindowAction::Confirm));
        if ok_hovered {
            hovered_node = Some(AI_OK);
        }
        let frame =
            self.tree
                .artwork_frame(origin, scale, hovered_node, (*ok_pressed).then_some(AI_OK));
        (frame, action)
    }
}

fn selector_confirmed(
    hovered: bool,
    input: super::spell_selection::SpellMouseInput,
    pressed: &mut bool,
) -> bool {
    if hovered && input.clicked {
        *pressed = true;
    }
    if *pressed && !input.held {
        *pressed = false;
        hovered
    } else {
        false
    }
}

/// Native 0x517cb3 (`CBLineupWindow`) screen rect on the 800x600 canvas (`230x250`).
pub(super) const LINEUP_WINDOW_PANEL: [f32; 4] = [9., 232., 239., 482.];
/// Native 0x570250/0x57026c formation slot rects (`1..=6`, each `40x38`) relative to `LINEUP_WINDOW_PANEL`.
pub(super) const LINEUP_SLOT_RECTS: [[f32; 4]; 6] = [
    [104., 188., 144., 226.],
    [46., 148., 86., 186.],
    [136., 87., 176., 125.],
    [65., 87., 105., 125.],
    [156., 148., 196., 186.],
    [104., 131., 144., 169.],
];
/// Native PAL3A `0x5ec170..0x5ec1a0` formation slot rects (`1..=6`, each `40x38`) relative to `LINEUP_WINDOW_PANEL`.
pub(super) const LINEUP_SLOT_RECTS_PAL3A: [[f32; 4]; 6] = [
    [101., 188., 141., 226.],
    [43., 148., 83., 186.],
    [133., 87., 173., 125.],
    [62., 87., 102., 125.],
    [153., 148., 193., 186.],
    [100., 131., 140., 169.],
];

pub(super) fn lineup_slot_rects(game: GameType) -> &'static [[f32; 4]; 6] {
    if game == GameType::PAL3A {
        &LINEUP_SLOT_RECTS_PAL3A
    } else {
        &LINEUP_SLOT_RECTS
    }
}

const LINEUP_BACKGROUND: u32 = 0;
const LINEUP_SLOT_START: u32 = 1;
const LINEUP_ROLE_START: u32 = LINEUP_SLOT_START + LINEUP_SLOT_RECTS.len() as u32;
const LINEUP_DRAG: u32 = LINEUP_ROLE_START + 5;

#[derive(Clone, Copy)]
pub(super) struct LineupMember {
    pub formation: i32,
    pub movable: bool,
    pub role_id: Option<u32>,
}

pub(super) struct LineupSelector {
    tree: UiTree,
    surface: CombatPaintSurface,
}

impl LineupSelector {
    fn new(game: GameType) -> Self {
        let slots = lineup_slot_rects(game).map(native_rect);
        let mut background = UiNode::new(
            LINEUP_BACKGROUND,
            "Lineup",
            UiRect::new(0., 0., 230., 250.),
            ControlKind::Static,
        );
        background.custom_paint = true;
        let mut roots = vec![background];
        let button = || ControlKind::Button {
            hover_sound: None,
            click_sound: None,
            selected: false,
        };
        for (index, rect) in slots.into_iter().enumerate() {
            roots.push(UiNode::new(
                LINEUP_SLOT_START + index as u32,
                format!("Formation {}", index + 1),
                rect,
                button(),
            ));
        }
        for id in LINEUP_ROLE_START..=LINEUP_DRAG {
            let name = if id == LINEUP_DRAG {
                "Dragged party member"
            } else {
                "Party member"
            };
            let mut node = UiNode::new(id, name, UiRect::default(), button());
            node.custom_paint = true;
            roots.push(node);
        }
        Self {
            tree: UiTree::from_roots(roots),
            surface: CombatPaintSurface,
        }
    }

    fn slots(&self) -> impl Iterator<Item = UiRect> + '_ {
        self.tree.roots()[LINEUP_SLOT_START as usize..LINEUP_ROLE_START as usize]
            .iter()
            .map(|node| node.rect)
    }

    fn formation_rect(&self, formation: i32) -> Option<UiRect> {
        self.slots().nth(formation.checked_sub(1)?.try_into().ok()?)
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        members: [Option<LineupMember>; 5],
        mouse: [f32; 2],
        left_pressed: bool,
        left_down: bool,
        drag_role: &mut Option<usize>,
        drag_offset: &mut [f32; 2],
        selected_role: &mut Option<usize>,
    ) -> (UiTreeFrame, Option<(usize, i32)>) {
        let [x, y] = [
            (mouse[0] - origin[0]) / scale,
            (mouse[1] - origin[1]) / scale,
        ];
        let hovered_slot = self.slots().position(|rect| rect.contains(x, y));
        let can_swap = |role: usize, target| {
            members[role].is_some_and(|member| member.movable && member.formation != target)
        };
        let mut swap = None;
        if left_pressed && drag_role.is_none() {
            if let (Some(role), Some(index)) = (*selected_role, hovered_slot) {
                let target = index as i32 + 1;
                if can_swap(role, target) {
                    *selected_role = None;
                    swap = Some((role, target));
                }
            }
            if swap.is_none() {
                for (role, member) in members.iter().enumerate() {
                    if let Some(member) = member
                        && member.movable
                        && let Some(rect) = self.formation_rect(member.formation)
                        && rect.contains(x, y)
                    {
                        *drag_role = Some(role);
                        *drag_offset = [x - rect.x, y - rect.y];
                        *selected_role = Some(role);
                        break;
                    }
                }
            }
        }
        let [left, top] = [x - drag_offset[0], y - drag_offset[1]];
        if let Some(role) = *drag_role
            && !left_pressed
            && !left_down
        {
            // The drop uses the unscaled portrait footprint, not the enlarged drag artwork.
            let best_slot = self
                .slots()
                .enumerate()
                .filter_map(|(index, slot)| {
                    let w = (left + 40.).min(slot.x + slot.width) - left.max(slot.x);
                    let h = (top + 38.).min(slot.y + slot.height) - top.max(slot.y);
                    (w > 0. && h > 0.).then_some((index as i32 + 1, w * h))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            *drag_role = None;
            if let Some((target, _)) = best_slot
                && can_swap(role, target)
            {
                *selected_role = None;
                swap = Some((role, target));
            }
        }

        let mut hovered = hovered_slot.map(|index| LINEUP_SLOT_START + index as u32);
        for (role, member) in members.into_iter().enumerate() {
            let id = LINEUP_ROLE_START + role as u32;
            let rect = member.and_then(|m| self.formation_rect(m.formation));
            let node = self.tree.node_mut(id).expect("lineup party member");
            let visible = rect.is_some() && *drag_role != Some(role);
            node.set_visible(visible);
            node.set_enabled(member.is_some_and(|m| m.movable));
            node.set_selected(*selected_role == Some(role));
            node.set_binding_key(member.and_then(|m| m.role_id).map(u64::from));
            if let Some(rect) = rect {
                node.rect = rect;
                if visible && rect.contains(x, y) {
                    hovered = Some(id);
                }
            }
        }
        let drag = self
            .tree
            .node_mut(LINEUP_DRAG)
            .expect("lineup drag artwork");
        drag.set_visible(drag_role.is_some());
        drag.set_selected(drag_role.is_some());
        drag.set_binding_key(
            drag_role
                .and_then(|role| members[role]?.role_id)
                .map(u64::from),
        );
        if drag_role.is_some() {
            drag.rect = UiRect::new(
                left + 20. - 20. * 1.4,
                top + 19. - 19. * 1.4,
                40. * 1.4,
                38. * 1.4,
            );
            if drag.rect.contains(x, y) {
                hovered = Some(LINEUP_DRAG);
            }
        }
        (
            self.tree
                .artwork_frame(origin, scale, hovered, drag_role.map(|_| LINEUP_DRAG)),
            swap,
        )
    }
}

/// Native PAL3 (`0x5702b0..0x5702dc`: 3 rows at y=57,94,132) vs PAL3A (`0x5ec1ac..0x5ec1f0`:
/// 2 heroine rows `yhwh`/`yhpx` at y=94,132, skipping the top row).
pub(super) fn protect_row_rect_index(game: GameType, row: usize) -> usize {
    if game == GameType::PAL3A {
        row + 1
    } else {
        row
    }
}

/// Native 0x517d23 (`CBProtectWindow`) screen rect on the 800x600 canvas (`230x200`).
pub(super) const PROTECT_WINDOW_PANEL: [f32; 4] = [10., 271., 240., 471.];
/// Native 0x5702c8/0x5702dc favorability progress bar rects (`184x38`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_BAR_RECTS: [[f32; 4]; 3] = [
    [27., 57., 211., 95.],
    [27., 94., 211., 132.],
    [27., 132., 211., 170.],
];
/// Native 0x5702b0/0x5702c4 heroine push-button rects (`32x32`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_BUTTON_RECTS: [[f32; 4]; 3] = [
    [37., 57., 69., 89.],
    [37., 94., 69., 126.],
    [37., 132., 69., 164.],
];
/// Native 0x51c0c6 (`0x11a` ok) rect (`92x26`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_OK_RECT: [f32; 4] = [68., 170., 160., 196.];

pub(super) const COMMAND_PANEL: [f32; 4] = [10., 225., 266., 481.];
/// Native 0x5196ec..0x51970b (`0x10d`, `control/mj`) rect (`84x84`) relative to `COMMAND_PANEL`.
pub(super) const MAGIC_SWORD_RECT: [f32; 4] = [-13., 185., 71., 269.];
/// Native 0x4dc284 / `0x56fc58` float threshold: Magic Sword button shows only when `charge > 199.9f`.
pub(super) const MAGIC_SWORD_RELEASE_THRESHOLD: f32 = 199.9;
pub(super) const COMMANDS: [(&str, [f32; 4]); 9] = [
    ("attack", [53., 156., 99., 202.]),
    ("skill", [57., 97., 103., 143.]),
    ("magic", [2., 153., 48., 199.]),
    ("item", [56., 208., 102., 254.]),
    ("lineup", [19., 192., 65., 238.]),
    ("ai", [19., 121., 65., 167.]),
    ("flee", [90., 192., 136., 238.]),
    ("protect", [90., 121., 136., 167.]),
    ("defence", [111., 153., 157., 199.]),
];
const COMMAND_BACKGROUND: u32 = COMMANDS.len() as u32;
const MAGIC_SWORD_COMMAND: u32 = COMMAND_BACKGROUND + 1;
const PROTECT_BACKGROUND: u32 = 0;
const PROTECT_OK: u32 = 1;

pub(super) struct ProtectSelector {
    tree: UiTree,
    surface: CombatPaintSurface,
}

#[derive(Clone, Copy, Default)]
struct ProtectRow {
    binding: Option<u64>,
    alive: bool,
    selected: bool,
    favor: f32,
}

impl ProtectSelector {
    fn new(game: GameType, row_count: usize) -> Self {
        let node = |id, name, rect, kind| {
            let mut node = UiNode::new(id, name, native_rect(rect), kind);
            node.custom_paint = true;
            node
        };
        let mut roots = vec![node(
            PROTECT_BACKGROUND,
            "Protect",
            [0., 0., 230., 200.],
            ControlKind::Static,
        )];
        for row in 0..row_count {
            let index = protect_row_rect_index(game, row);
            roots.push(node(
                Self::role_node(row) - 1,
                "Favorability",
                PROTECT_BAR_RECTS[index],
                ControlKind::Static,
            ));
            roots.push(node(
                Self::role_node(row),
                "Protect party member",
                PROTECT_BUTTON_RECTS[index],
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            ));
        }
        roots.push(node(
            PROTECT_OK,
            "Confirm protect",
            PROTECT_OK_RECT,
            ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            },
        ));
        Self {
            tree: UiTree::from_roots(roots),
            surface: CombatPaintSurface,
        }
    }

    fn role_node(row: usize) -> u32 {
        3 + 2 * row as u32
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        rows: &[(usize, ProtectRow)],
        hovered: impl Fn(UiRect) -> bool,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
    ) -> (UiTreeFrame, Option<ProtectWindowAction>) {
        let mut hovered_node = None;
        let mut action = None;
        for (row, &(slot, state)) in rows.iter().enumerate() {
            let id = Self::role_node(row);
            let node = self.tree.node_mut(id).expect("protect party member");
            node.set_enabled(state.alive);
            node.set_selected(state.selected);
            node.set_binding_key(state.binding);
            if state.alive && hovered(node.rect.scaled(origin, scale)) && hovered_node.is_none() {
                hovered_node = Some(id);
                if input.clicked {
                    action = Some(ProtectWindowAction::Toggle(slot));
                }
            }
        }
        let ok_hovered = hovered(
            self.tree
                .node(PROTECT_OK)
                .expect("protect confirmation")
                .rect
                .scaled(origin, scale),
        );
        if selector_confirmed(ok_hovered, input, ok_pressed) && action.is_none() {
            action = Some(ProtectWindowAction::Confirm);
        }
        let hovered_node = if ok_hovered {
            Some(PROTECT_OK)
        } else {
            hovered_node
        };
        (
            self.tree.artwork_frame(
                origin,
                scale,
                hovered_node,
                (*ok_pressed).then_some(PROTECT_OK),
            ),
            action,
        )
    }
}

fn native_rect([x, y, right, bottom]: [f32; 4]) -> UiRect {
    UiRect::new(x, y, right - x, bottom - y)
}

/// Native PAL3A `CCBControlWindow::HandleInput` (`0x50f405`) keyboard actions.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum CommandWheelKey {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Reset,
}

#[derive(Default)]
pub(super) struct CommandButtons {
    pub states: [usize; 9],
    pub focused: Option<usize>,
    pub magic_sword_state: usize,
    pub audio: Vec<super::audio_playback::AudioCue>,
    wheel: Option<CommandWheel>,
}

struct CommandWheel {
    tree: UiTree,
    surface: CombatPaintSurface,
}

struct PreparedCommandWheel<'a> {
    wheel: &'a CommandWheel,
    frame: UiTreeFrame,
    states: [usize; 9],
    enabled: [bool; 9],
    sword_state: usize,
}

impl CommandWheel {
    fn new() -> Self {
        let mut background = UiNode::new(
            COMMAND_BACKGROUND,
            "Command wheel",
            UiRect::new(0., 0., 256., 256.),
            ControlKind::Static,
        );
        background.custom_paint = true;
        let mut sword = UiNode::new(
            MAGIC_SWORD_COMMAND,
            "Magic Sword",
            native_rect(MAGIC_SWORD_RECT),
            ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            },
        );
        sword.custom_paint = true;
        sword.set_visible(false);
        let roots = std::iter::once(background)
            .chain(COMMANDS.into_iter().enumerate().map(
                |(index, (name, [x, y, right, bottom]))| {
                    let mut node = UiNode::new(
                        index as u32,
                        name,
                        native_rect([x, y, right, bottom]),
                        ControlKind::Button {
                            hover_sound: None,
                            click_sound: None,
                            selected: false,
                        },
                    );
                    node.custom_paint = true;
                    node
                },
            ))
            .chain(std::iter::once(sword))
            .collect();
        Self {
            tree: UiTree::from_roots(roots),
            surface: CombatPaintSurface,
        }
    }

    fn bounds(&self, id: u32) -> UiRect {
        self.tree.node(id).expect("native command wheel node").rect
    }

    fn position_sword(&mut self, origin: [f32; 2], window: [f32; 2], scale: f32) {
        let mut rect = native_rect(MAGIC_SWORD_RECT);
        rect.x += (window[0] - origin[0]) / scale;
        rect.y += (window[1] - origin[1]) / scale;
        self.tree
            .node_mut(MAGIC_SWORD_COMMAND)
            .expect("Magic Sword node")
            .rect = rect;
    }

    fn prepare(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        source: usize,
        enabled: [bool; 9],
        states: [usize; 9],
        sword: Option<usize>,
    ) -> PreparedCommandWheel<'_> {
        for (node, enabled) in self.tree.roots_mut()[1..].iter_mut().zip(enabled) {
            node.set_enabled(enabled);
            node.set_binding_key(Some(source as u64));
        }
        let sword_node = self
            .tree
            .node_mut(MAGIC_SWORD_COMMAND)
            .expect("Magic Sword node");
        sword_node.set_visible(sword.is_some());
        sword_node.set_binding_key(sword.map(|_| source as u64));
        let foremost = |state| {
            sword
                .filter(|&value| value == state)
                .map(|_| MAGIC_SWORD_COMMAND)
                .or_else(|| {
                    states
                        .iter()
                        .rposition(|&value| value == state)
                        .map(|id| id as u32)
                })
        };
        let frame = self
            .tree
            .artwork_frame(origin, scale, foremost(1), foremost(2));
        PreparedCommandWheel {
            wheel: self,
            frame,
            states,
            enabled,
            sword_state: sword.unwrap_or_default(),
        }
    }
}

impl PreparedCommandWheel<'_> {
    fn present(
        &self,
        skin: &BattleUiSkin,
        ui: &ImmediateUi,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let bounds = ctx.bounds;
            let rect = [
                bounds.x,
                bounds.y,
                bounds.x + bounds.width,
                bounds.y + bounds.height,
            ];
            if ctx.id == COMMAND_BACKGROUND {
                skin.image(ui, &skin.background, rect, [256., 256.], u32::MAX);
            } else if ctx.id == MAGIC_SWORD_COMMAND {
                if let Some(sprites) = &skin.magic_sword {
                    let local = self.wheel.bounds(ctx.id);
                    let sprite = &sprites[self.sword_state.min(2)];
                    let uv = bitmap_uv(
                        [sprite.width(), sprite.height()],
                        [local.width, local.height],
                    );
                    ui.with_clip_rect([0., 0.], ui.combat_display_size(), false, || {
                        ui.with_window_surface(|surface| {
                            skin.image_on(surface, sprite, rect, uv, u32::MAX)
                        });
                    });
                }
            } else {
                let index = ctx.id as usize;
                let local = self.wheel.bounds(ctx.id);
                for state in [
                    Some(self.states[index]),
                    (!self.enabled[index]).then_some(3),
                ]
                .into_iter()
                .flatten()
                {
                    skin.image(
                        ui,
                        &skin.buttons[index][state],
                        rect,
                        [local.width, local.height],
                        u32::MAX,
                    );
                }
            }
        };
        let CommandWheel { tree, surface } = self.wheel;
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), "Battle commands", false, |layer| {
                layer.present_tree(UiTreeId(1), surface, tree, &self.frame, Some(&painter));
            });
        } else {
            tree.paint_frame_with(surface, &self.frame, &painter);
        }
    }
}

impl CommandButtons {
    /// Native `CCBControlWindow::CanHandleMiddle` (`0x50f93e`): whether any middle
    /// column button (`attack=0`, `skill=1`, `item=3`) is enabled.
    fn can_handle_middle(enabled: [bool; 9]) -> bool {
        enabled[0] || enabled[1] || enabled[3]
    }

    fn first_enabled_in(enabled: [bool; 9], order: &[usize]) -> Option<usize> {
        order.iter().copied().find(|&idx| enabled[idx])
    }

    fn step_cycle(enabled: [bool; 9], start: usize, next: &[usize; 9]) -> Option<usize> {
        let mut cur = next[start];
        for _ in 0..9 {
            if enabled[cur] {
                return Some(cur);
            }
            cur = next[cur];
        }
        None
    }

    /// Native PAL3A `CCBControlWindow::HandleInput` (`0x50f405`), `KeyPressed` (`0x50f48b`),
    /// `DefaultKey` (`0x50f538`), and `MoveButtons` (`0x50f96d..0x50fe51`).
    pub(super) fn handle_key(&mut self, enabled: [bool; 9], key: CommandWheelKey) -> Option<usize> {
        const UP_NEXT: [usize; 9] = [2, 6, 8, 7, 5, 1, 2, 4, 3];
        const DOWN_NEXT: [usize; 9] = [4, 5, 6, 8, 7, 4, 1, 3, 2];

        match key {
            CommandWheelKey::Reset => {
                self.focused = if enabled[0] {
                    Some(0)
                } else {
                    Self::step_cycle(enabled, 0, &UP_NEXT)
                };
                None
            }
            CommandWheelKey::Confirm => {
                let current = self.focused.unwrap_or(0);
                if enabled[current] {
                    self.focused = None;
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa001".into(),
                    });
                    Some(current)
                } else {
                    None
                }
            }
            CommandWheelKey::Up => {
                let current = self.focused.unwrap_or(0);
                self.focused = Self::step_cycle(enabled, current, &UP_NEXT);
                None
            }
            CommandWheelKey::Down => {
                let current = self.focused.unwrap_or(0);
                self.focused = Self::step_cycle(enabled, current, &DOWN_NEXT);
                None
            }
            CommandWheelKey::Left => {
                let current = self.focused.unwrap_or(0);
                if !Self::can_handle_middle(enabled) {
                    if enabled[current] {
                        self.focused = Some(current);
                    }
                    return None;
                }
                self.focused = match current {
                    0 => Self::first_enabled_in(enabled, &[1, 3, 0]),
                    1 => Self::first_enabled_in(enabled, &[3, 0, 1]),
                    3 => Self::first_enabled_in(enabled, &[0, 1, 3]),
                    5 | 6 => Self::first_enabled_in(enabled, &[1, 3, 0]),
                    _ => Self::first_enabled_in(enabled, &[0, 1, 3]),
                };
                None
            }
            CommandWheelKey::Right => {
                let current = self.focused.unwrap_or(0);
                if !Self::can_handle_middle(enabled) {
                    if enabled[current] {
                        self.focused = Some(current);
                    }
                    return None;
                }
                self.focused = match current {
                    0 => Self::first_enabled_in(enabled, &[3, 1, 0]),
                    3 => Self::first_enabled_in(enabled, &[1, 0, 3]),
                    1 => Self::first_enabled_in(enabled, &[0, 3, 1]),
                    7 | 8 => Self::first_enabled_in(enabled, &[3, 1, 0]),
                    _ => Self::first_enabled_in(enabled, &[0, 3, 1]),
                };
                None
            }
        }
    }

    fn update_magic_sword(
        &mut self,
        visible: bool,
        hovered: bool,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> bool {
        if !visible || !permitted {
            self.magic_sword_state = 0;
            return false;
        }
        let state = &mut self.magic_sword_state;
        if *state != 2 {
            *state = usize::from(hovered);
        }
        if hovered && input.clicked {
            *state = 2;
        }
        if *state == 2 && !input.held {
            *state = usize::from(hovered);
            if hovered {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa001".into(),
                });
                return true;
            }
        }
        false
    }

    fn update(
        &mut self,
        enabled: [bool; 9],
        hovered: [bool; 9],
        input: super::spell_selection::SpellMouseInput,
        mut permitted: bool,
    ) -> Option<usize> {
        let mut chosen = None;
        // Native 445c60 visits children backwards; disabled buttons do not consume input.
        for index in (0..9).rev() {
            let state = &mut self.states[index];
            if !enabled[index] {
                *state = 0;
                if hovered[index] && input.clicked {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                }
            } else if !permitted {
                *state = 0;
            } else {
                if *state != 2 {
                    *state = usize::from(hovered[index]);
                }
                if hovered[index] && input.clicked {
                    *state = 2;
                }
                if *state == 2 && !input.held {
                    *state = usize::from(hovered[index]);
                    if hovered[index] {
                        chosen = Some(index);
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa001".into(),
                        });
                    }
                }
                if hovered[index] {
                    self.focused = None;
                    permitted = false;
                }
            }
        }
        if let Some(focused) = self.focused {
            if enabled[focused] && self.states[focused] == 0 {
                self.states[focused] = 1;
            } else if !enabled[focused] {
                self.focused = None;
            }
        }
        chosen
    }
}

pub(crate) struct BattleUiSkin {
    game: GameType,
    background: ComRc<ISprite>,
    buttons: [[ComRc<ISprite>; 4]; 9],
    magic_sword: Option<[ComRc<ISprite>; 3]>,
    five_lineup_badges: Option<[[ComRc<ISprite>; 5]; 2]>,
    five_wheel: Option<FiveWheelArtwork>,
    portraits: [ComRc<ISprite>; 5],
    hud: HudArtwork,
    timeline: TimelineArtwork,
    spells: SpellArtwork,
    ai_window: AiWindowArtwork,
    lineup_window: LineupWindowArtwork,
    protect_window: ProtectWindowArtwork,
    spell_names: [ComRc<ISprite>; 2],
    dialog_bubble: ComRc<ISprite>,
    textures: Rc<RefCell<dyn TextureResolver>>,
    result: Rc<ResultArtwork>,
    stats: Rc<StatsData>,
}

impl BattleUiSkin {
    pub(crate) fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        textures: Rc<RefCell<dyn TextureResolver>>,
    ) -> Result<Self> {
        let game = assets.game();
        if !matches!(game, GameType::PAL3 | GameType::PAL3A) {
            bail!("Native combat artwork is only verified for PAL3 and PAL3A");
        }
        let load_base = |path: &str| {
            let bytes = assets
                .vfs()
                .read_to_end(format!("/basedata/basedata/{path}.tga"))
                .with_context(|| format!("Cannot read combat artwork {path}"))?;
            let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .with_context(|| format!("Cannot decode combat artwork {path}"))?
                .to_rgba8();
            uploader
                .upload(rgba.to_vec(), rgba.width(), rgba.height())
                .with_context(|| format!("Cannot upload combat artwork {path}"))
        };
        let load = |path: &str| load_base(&format!("ui/combat/{path}"));
        let mut buttons = Vec::new();
        for (name, _) in COMMANDS {
            let states = (0..4)
                .map(|state| load(&format!("control/{name}{state}")))
                .collect::<Result<Vec<_>>>()?;
            buttons.push(states.try_into().ok().unwrap());
        }
        let (portrait_names, nameplate_names) = match game {
            GameType::PAL3 => (
                ["Jingtian", "Xuejian", "Longkui", "Zixuan", "Changqing"],
                [
                    "JingtianName",
                    "XuejianName",
                    "LongkuiName",
                    "ZixuanName",
                    "ChangqingName",
                ],
            ),
            GameType::PAL3A => (
                ["tx1", "tx2", "tx3", "tx4", "tx5"],
                ["wz_ngh", "wz_wh", "wz_px", "wz_xx", "wz_lyg"],
            ),
            _ => unreachable!(),
        };
        let portraits = portrait_names
            .into_iter()
            .map(|name| load(&format!("state/{name}")))
            .collect::<Result<Vec<_>>>()?;
        let hud_names = nameplate_names
            .into_iter()
            .map(|name| load(&format!("state/{name}")))
            .collect::<Result<Vec<_>>>()?;
        let state_panel = load("state/StatePanel")?;
        let panels = match game {
            GameType::PAL3 => [load("state/StatePanel0")?, state_panel],
            GameType::PAL3A => [state_panel.clone(), state_panel],
            _ => unreachable!(),
        };
        let sword = match game {
            GameType::PAL3 => Some([load("state/swordbar")?, load("state/sword")?]),
            GameType::PAL3A => None,
            _ => unreachable!(),
        };
        let magic_sword = match game {
            GameType::PAL3 => Some([
                load("control/mj0")?,
                load("control/mj1")?,
                load("control/mj2")?,
            ]),
            GameType::PAL3A => None,
            _ => unreachable!(),
        };
        // Native PAL3A `0x55e9cc..0x55e9f4`: element 1..=5 (Water, Fire, Wind, Thunder, Earth)
        // maps to `{w,e}_sx{0,1,3,2,4}.tga`.
        let five_lineup_badges = match game {
            GameType::PAL3A => Some([
                ["w_sx0", "w_sx1", "w_sx3", "w_sx2", "w_sx4"]
                    .into_iter()
                    .map(|name| load(&format!("control/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                ["e_sx0", "e_sx1", "e_sx3", "e_sx2", "e_sx4"]
                    .into_iter()
                    .map(|name| load(&format!("control/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            ]),
            GameType::PAL3 => None,
            _ => unreachable!(),
        };
        // Native PAL3A `0x513970..0x513c59` (`CBFiveWheelWindow`):
        // wheel panel `wll.tga`, petals `0x220..=0x224` (`wt{4-slot}{0..3}`, `unwt{4-slot}{0..3}`),
        // and center Transform button `0x225` (`bs{0..3}`, `unbs`).
        let five_wheel = match game {
            GameType::PAL3A => {
                let mut petals_disabled = Vec::with_capacity(5);
                let mut petals_enabled = Vec::with_capacity(5);
                for slot in 0..5 {
                    let asset_idx = 4 - slot;
                    petals_disabled.push([
                        load(&format!("control/unwt{asset_idx}0"))?,
                        load(&format!("control/unwt{asset_idx}1"))?,
                        load(&format!("control/unwt{asset_idx}2"))?,
                    ]);
                    petals_enabled.push([
                        load(&format!("control/wt{asset_idx}0"))?,
                        load(&format!("control/wt{asset_idx}1"))?,
                        load(&format!("control/wt{asset_idx}2"))?,
                    ]);
                }
                Some(FiveWheelArtwork {
                    panel: load("control/wll")?,
                    petals_disabled: petals_disabled.try_into().ok().unwrap(),
                    petals_enabled: petals_enabled.try_into().ok().unwrap(),
                    transform_disabled: load("control/unbs")?,
                    transform_enabled: [
                        load("control/bs0")?,
                        load("control/bs1")?,
                        load("control/bs2")?,
                    ],
                    imbibe_orbs: [
                        load("control/ImbibeNimbus0")?,
                        load("control/ImbibeNimbus1")?,
                        load("control/ImbibeNimbus2")?,
                        load("control/ImbibeNimbus3")?,
                        load("control/ImbibeNimbus4")?,
                    ],
                })
            }
            GameType::PAL3 => None,
            _ => unreachable!(),
        };
        let mut markers = HashMap::new();
        for entry in assets
            .vfs()
            .entries("/basedata/basedata/ui/combat/attacksequen")?
        {
            let entry = entry?;
            let path = Path::new(&entry.name);
            if !path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("tga"))
            {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("Invalid timeline artwork name")?;
            markers.insert(
                name.to_ascii_lowercase(),
                load(&format!("AttackSequen/{name}"))?,
            );
        }
        let timeline = TimelineArtwork {
            background: markers
                .remove("back")
                .context("Missing native timeline background")?,
            markers,
        };
        // Native PAL3A `0x55e8a8..0x55e8b8`: slot 0..4 maps to `w6, w2, w3, w4, w5`.
        let ai_name_files = match game {
            GameType::PAL3 => ["jingtian", "xuejian", "longkui", "zixuan", "changqing"],
            GameType::PAL3A => ["w6", "w2", "w3", "w4", "w5"],
            _ => unreachable!(),
        };
        let ai_window = AiWindowArtwork {
            background: load("control/AI/back")?,
            names: ai_name_files
                .into_iter()
                .map(|name| load(&format!("control/AI/{name}")))
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
            toggles: ["attack", "item", "skill", "magic", "affirmative", "ai"]
                .into_iter()
                .map(|name| {
                    Ok([
                        load(&format!("control/AI/{name}0"))?,
                        load(&format!("control/AI/{name}1"))?,
                    ])
                })
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
            ok: [
                load("control/AI/ok0")?,
                load("control/AI/ok1")?,
                load("control/AI/ok2")?,
            ],
        };
        let lineup_role_files = match game {
            GameType::PAL3 => [
                ("jingtian", "jingtian_d"),
                ("xuejian", "xuejian_d"),
                ("longkui", "longkui_d"),
                ("zixuan", "zixuan_d"),
                ("changqing", "changqing_d"),
            ],
            GameType::PAL3A => [
                ("zngh01", "zngh02"),
                ("zwh01", "zwh02"),
                ("zpx01", "zpx02"),
                ("zxx01", "zxx02"),
                ("zlyg01", "zlyg02"),
            ],
            _ => unreachable!(),
        };
        let lineup_window = LineupWindowArtwork {
            background: load("control/Lineup/back")?,
            roles: lineup_role_files
                .into_iter()
                .map(|(normal, disabled)| {
                    Ok([
                        load(&format!("control/Lineup/{normal}"))?,
                        load(&format!("control/Lineup/{disabled}"))?,
                    ])
                })
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
        };
        let protect_role_files: &[(usize, &str)] = match game {
            GameType::PAL3 => &[(1, "xuejian"), (2, "longkui"), (3, "zixuan")],
            GameType::PAL3A => &[(1, "yhwh"), (2, "yhpx")],
            _ => unreachable!(),
        };
        let protect_window = ProtectWindowArtwork {
            background: load("control/Protect/back")?,
            bar_back: load("control/Protect/Progressbar")?,
            bar_fill: load("control/Protect/Progress")?,
            bar_ball: load("control/Protect/ball")?,
            roles: protect_role_files
                .iter()
                .map(|&(slot, prefix)| {
                    Ok((
                        slot,
                        [
                            load(&format!("control/Protect/{prefix}0"))?,
                            load(&format!("control/Protect/{prefix}1"))?,
                            load(&format!("control/Protect/{prefix}3"))?,
                        ],
                    ))
                })
                .collect::<Result<Vec<_>>>()?,
            ok: [
                load("control/Protect/ok0")?,
                load("control/Protect/ok1")?,
                load("control/Protect/ok2")?,
            ],
        };
        Ok(Self {
            game,
            spell_names: [load("TricknameBack")?, load("TricknameBack2")?],
            dialog_bubble: load("dialog")?,
            ai_window,
            lineup_window,
            protect_window,
            spells: SpellArtwork {
                panel: load("control/MagicList/MagicPanel")?,
                skill_panel: load("control/SkillList/SkillPanel")?,
                item_panel: load("control/ItemList/ItemPanel")?,
                selection: load("control/itemlist/selpic")?,
                scroll: (0..10)
                    .map(|index| load(&format!("control/ScrollBar/scrollbar{index}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                tabs: super::spell_selection::TABS
                    .iter()
                    .map(|name| {
                        Ok([
                            load(&format!("control/MagicList/{name}0"))?,
                            load(&format!("control/MagicList/{name}1"))?,
                        ])
                    })
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                disabled_tabs: match game {
                    GameType::PAL3A => super::spell_selection::TABS[..5]
                        .iter()
                        .map(|name| Ok(Some(load(&format!("control/MagicList/un{name}0"))?)))
                        .collect::<Result<Vec<_>>>()?
                        .try_into()
                        .ok()
                        .unwrap(),
                    GameType::PAL3 => std::array::from_fn(|_| None),
                    _ => unreachable!(),
                },
                item_tabs: super::spell_selection::ITEM_TABS
                    .iter()
                    .map(|name| {
                        Ok([
                            load(&format!("control/itemlist/{name}0"))?,
                            load(&format!("control/itemlist/{name}1"))?,
                        ])
                    })
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            stats: assets.stats_data(),
            timeline,
            hud: HudArtwork {
                panels,
                names: hud_names.try_into().ok().unwrap(),
                bars: [
                    load("state/ProgBar")?,
                    load("state/ProgBar_HP")?,
                    load("state/ProgBar_GP")?,
                    load("state/ProgBar_MP")?,
                ],
                sword,
                number: load_base("gbdata/number")?,
                statuses: party_hud::STATUS_ART
                    .iter()
                    .map(|(_, name, _, _, _)| load(&format!("state/specstate/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            result: Rc::new(ResultArtwork::load(assets, uploader, textures.clone())?),
            background: load("control/back")?,
            buttons: buttons.try_into().ok().unwrap(),
            magic_sword,
            five_lineup_badges,
            five_wheel,
            portraits: portraits.try_into().ok().unwrap(),
            textures,
        })
    }

    pub(super) fn result_overlays(&self) -> super::trial_result::EndingUiOverlays {
        self.result.overlays()
    }

    pub(super) fn result_presentation(&self) -> TrialResultUi {
        self.result.presentation()
    }

    pub(super) fn role_name(&self, role: u32) -> Option<&str> {
        self.stats.combat_role(role).map(|role| role.name.as_str())
    }

    #[cfg(test)]
    pub(super) fn spell_names(
        &self,
        ui: &UiManager,
        spells: [Option<u32>; 2],
        view: &mut SpellBannerView,
    ) {
        let captions = spells.map(|spell| spell.map(BannerCaption::Spell));
        self.spell_name_captions(ui, &captions, view, None);
    }

    pub(super) fn spell_name_captions(
        &self,
        ui: &UiManager,
        captions: &[Option<BannerCaption>; 2],
        view: &mut SpellBannerView,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let names = captions.each_ref().map(|caption| match caption {
            Some(BannerCaption::Spell(spell)) if *spell != 0 => self
                .stats
                .magic(*spell)
                .map(|definition| definition.name.as_str()),
            Some(BannerCaption::Text(text)) if !text.is_empty() => Some(text.as_str()),
            _ => None,
        });
        let frame = view.prepare(origin, scale, captions, names);
        if captions.iter().all(Option::is_none) {
            return;
        }
        ui.with_immediate_window(
            "PAL3 native spell names",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([800. * scale, 100. * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                no_focus_on_appearing: true,
                no_inputs: true,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    let side = ctx.id as usize;
                    self.image(
                        imm,
                        &self.spell_names[side],
                        combat_canvas_rect(ctx.logical_bounds, origin, scale),
                        ctx.logical_size,
                        u32::MAX,
                    );
                    let Some(text) = names[side] else {
                        return;
                    };
                    for (glyph, position) in spell_name::glyphs_for_game(self.game, text) {
                        super::ui::draw_spell_text(
                            imm,
                            glyph.encode_utf8(&mut [0; 4]),
                            [
                                origin[0] + position[0] as f32 * scale,
                                origin[1] + position[1] as f32 * scale,
                            ],
                            scale * 1.25,
                            [1.; 4],
                        );
                    }
                };
                if let Some(inspection) = inspection {
                    inspection.layer(UiLayerId(6), "Spell name banners", false, |layer| {
                        layer.present_tree(
                            UiTreeId(1),
                            &view.surface,
                            &view.tree,
                            &frame,
                            Some(&painter),
                        );
                    });
                } else {
                    view.tree.paint_frame_with(&view.surface, &frame, &painter);
                }
            },
        );
    }

    /// Native PAL3A `0x50e576..0x50ec60`: renders active `ImbibeNimbus0..4.tga` (`32x32`)
    /// flying spirit orbs in 800×600 UI space.
    pub(super) fn draw_imbibe_orbs(
        &self,
        ui: &UiManager,
        overlay: &mut ImbibeOverlay,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let Some(wheel) = &self.five_wheel else {
            return;
        };
        if overlay.flights.is_empty() {
            return;
        }
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let mut layer = inspection.map(|inspection| {
            let index = inspection.ensure_layer(UiLayerId(5), "Absorption orbs", false);
            inspection.layer_mut(index)
        });
        ui.with_surface(UiDrawLayer::Foreground, |foreground| {
            for flight in &mut overlay.flights {
                let frame = flight.prepare(origin, scale);
                let sprite = &wheel.imbibe_orbs[flight.orb.slot.min(4)];
                let uv = bitmap_uv(
                    [sprite.width(), sprite.height()],
                    [IMBIBE_ORB_SIZE, IMBIBE_ORB_SIZE],
                );
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    self.image_on(
                        foreground,
                        sprite,
                        combat_canvas_rect(ctx.logical_bounds, origin, scale),
                        uv,
                        u32::MAX,
                    );
                };
                if let Some(layer) = layer.as_deref_mut() {
                    layer.present_tree(
                        flight.id,
                        &overlay.surface,
                        &flight.tree,
                        &frame,
                        Some(&painter),
                    );
                } else {
                    flight
                        .tree
                        .paint_frame_with(&overlay.surface, &frame, &painter);
                }
            }
        });
    }

    pub(super) fn five_wheel(
        &self,
        ui: &UiManager,
        stages: [u8; 5],
        transform_level: u8,
        source: Option<usize>,
        clicked: bool,
        view: &mut FiveSpiritHud,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Option<FiveWheelAction> {
        let Some(wheel) = &self.five_wheel else {
            return None;
        };
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let [pl, pt, pr, pb] = FIVE_WHEEL_PANEL_RECT;
        let mut action = None;
        ui.with_immediate_window(
            "PAL3A native five wheel",
            ImmediateWindowOptions {
                position: Some([origin[0] + pl * scale, origin[1] + pt * scale]),
                size: Some([(pr - pl) * scale, (pb - pt) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                no_focus_on_appearing: true,
                no_bring_to_front_on_focus: true,
                no_inputs: source.is_none(),
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                let frame = view.prepare_wheel(
                    origin,
                    scale,
                    stages,
                    transform_level,
                    source,
                    imm.combat_mouse_pos(),
                    imm.combat_mouse_down(UiMouseButton::Left),
                );
                if clicked {
                    action = frame.hovered_action;
                }
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    let sprite = match ctx.id {
                        0 => &wheel.panel,
                        6 if ctx.enabled => &wheel.transform_enabled[frame.states[5]],
                        6 => &wheel.transform_disabled,
                        id => {
                            let slot = id as usize - 1;
                            let state = frame.states[slot];
                            if ctx.enabled {
                                &wheel.petals_enabled[slot][state]
                            } else {
                                &wheel.petals_disabled[slot][state]
                            }
                        }
                    };
                    self.image(
                        imm,
                        sprite,
                        combat_canvas_rect(ctx.logical_bounds, origin, scale),
                        ctx.logical_size,
                        u32::MAX,
                    );
                };
                view.present(UiTreeId(1), &view.wheel, &frame.tree, &painter, inspection);
            },
        );
        action
    }

    pub(super) fn five_lineup_badge(
        &self,
        ui: &UiManager,
        element: u8,
        owner: u8,
        view: &mut FiveSpiritHud,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let Some(badges) = &self.five_lineup_badges else {
            return;
        };
        if !(1..=5).contains(&element) || !(1..=2).contains(&owner) {
            return;
        }
        let sprite = &badges[(owner - 1) as usize][(element - 1) as usize];
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let [l, t, r, b] = FIVE_LINEUP_BADGE_RECT;
        ui.with_immediate_window(
            "PAL3A native five lineup badge",
            ImmediateWindowOptions {
                position: Some([origin[0] + l * scale, origin[1] + t * scale]),
                size: Some([(r - l) * scale, (b - t) * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                no_focus_on_appearing: true,
                no_inputs: true,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                view.badge
                    .root_mut()
                    .set_binding_key(Some((u64::from(owner) << 8) | u64::from(element)));
                let frame = view.badge.artwork_frame(origin, scale, None, None);
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    self.image(
                        imm,
                        sprite,
                        combat_canvas_rect(ctx.logical_bounds, origin, scale),
                        ctx.logical_size,
                        u32::MAX,
                    );
                };
                view.present(UiTreeId(2), &view.badge, &frame, &painter, inspection);
            },
        );
    }

    pub(super) fn spell_panel(
        &self,
        ui: &ImmediateUi,
        scale: f32,
        source: usize,
        selected: usize,
        disabled_tab: Option<usize>,
        hovered: Option<usize>,
        panel: &mut CombatListPanel,
        content: SpellPanelContent<'_>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let origin = ui.window_pos();
        panel.bind_content(source, selected, &content);
        let frame = panel.prepare(origin, scale, source, selected, disabled_tab, hovered);
        self.paint_list_panel(
            ui,
            panel,
            &frame,
            scale,
            "Battle spells",
            16.,
            content.scroll,
            inspection,
            |index, enabled| {
                super::ui::draw_spell_row_text(
                    ui,
                    &content.visible[index],
                    index,
                    origin,
                    scale,
                    enabled,
                )
            },
            |ctx| {
                if ctx.id == LIST_PANEL {
                    &self.spells.panel
                } else {
                    let tab = (ctx.id - LIST_TAB_START) as usize;
                    if !ctx.enabled
                        && let Some(Some(disabled)) = self.spells.disabled_tabs.get(tab)
                    {
                        disabled
                    } else {
                        &self.spells.tabs[tab][usize::from(tab == selected)]
                    }
                }
            },
        );
    }

    fn paint_list_panel<'a>(
        &'a self,
        ui: &ImmediateUi,
        panel: &CombatListPanel,
        frame: &UiTreeFrame,
        scale: f32,
        name: &str,
        row_clip_inset: f32,
        scroll: &[(usize, [i32; 4])],
        inspection: Option<&mut UiInspectionCollector>,
        draw_row: impl Fn(usize, bool),
        sprite_for_header: impl Fn(UiPaintContext) -> &'a ComRc<ISprite>,
    ) {
        let origin = ui.window_pos();
        let list = panel.list;
        let [left, top, right, bottom] = list;
        let rows = &panel.tree.roots()[panel.row_start..panel.scroll_start()];
        let last_row = rows.iter().rposition(|node| node.visible);
        let selected_row = rows.iter().position(|node| {
            let state = frame.root_control_state(node);
            state.visible && state.selected
        });
        let row_start = panel.row_start as u32;
        let scroll_start = panel.scroll_start() as u32;
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            if (row_start..scroll_start).contains(&ctx.id) {
                let index = (ctx.id - row_start) as usize;
                ui.with_clip_rect(
                    [origin[0] + left * scale, origin[1] + top * scale],
                    [
                        origin[0] + (right - row_clip_inset) * scale,
                        origin[1] + bottom * scale,
                    ],
                    false,
                    || draw_row(index, ctx.enabled),
                );
                // Native SelPic sits above every row's glyphs but below the scrollbar child.
                if last_row == Some(index)
                    && let Some(row) = selected_row
                {
                    self.list_selection(ui, scale, list, row);
                }
                return;
            }
            let sprite = if ctx.id >= scroll_start {
                let (image, _) = scroll[(ctx.id - scroll_start) as usize];
                &self.spells.scroll[image]
            } else {
                sprite_for_header(ctx)
            };
            let rect = ctx.bounds;
            self.image(
                ui,
                sprite,
                [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                ctx.logical_size,
                u32::MAX,
            );
        };
        let CombatListPanel { tree, surface, .. } = panel;
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), name, true, |layer| {
                layer.present_tree(UiTreeId(1), surface, tree, frame, Some(&painter));
            });
        } else {
            tree.paint_frame_with(surface, frame, &painter);
        }
    }

    fn list_selection(&self, ui: &ImmediateUi, scale: f32, list: [f32; 4], row: usize) {
        // Retail draws SelPic over the glyphs, immediately before the scrollbar child.
        let origin = ui.window_pos();
        let rect = super::spell_selection::selection_rect_for_list(list, row);
        self.image_uv(
            ui,
            &self.spells.selection,
            [
                origin[0] + (list[0] + rect[0]) * scale,
                origin[1] + (list[1] + rect[1]) * scale,
                origin[0] + (list[0] + rect[2]) * scale,
                origin[1] + (list[1] + rect[3]) * scale,
            ],
            [
                0.,
                1. - (rect[3] - rect[1] - 0.5) / self.spells.selection.height() as f32,
                1.,
                1.,
            ],
            u32::from_le_bytes([168, 168, 168, 200]),
        );
    }

    pub(super) fn skill_panel(
        &self,
        ui: &ImmediateUi,
        scale: f32,
        source: usize,
        rows: &[super::spell_selection::SkillRow<'_>],
        executable: &[bool],
        selected: Option<usize>,
        scroll: &[(usize, [i32; 4])],
        panel: &mut CombatListPanel,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let origin = ui.window_pos();
        panel.bind_list(
            source,
            0,
            rows.iter()
                .zip(executable)
                .map(|(row, &enabled)| (row.definition.id, row.definition.name.as_str(), enabled)),
            selected,
            scroll,
        );
        let frame = panel.tree.artwork_frame(origin, scale, None, None);
        self.paint_list_panel(
            ui,
            panel,
            &frame,
            scale,
            "Battle skills",
            0.,
            scroll,
            inspection,
            |index, enabled| {
                super::ui::draw_skill_row_text(
                    ui,
                    &rows[index],
                    self.game,
                    index,
                    origin,
                    scale,
                    enabled,
                )
            },
            |_| &self.spells.skill_panel,
        );
    }

    pub(super) fn item_panel(
        &self,
        ui: &ImmediateUi,
        scale: f32,
        source: usize,
        active_tab: usize,
        rows: &[super::spell_selection::ItemRow],
        executable: &[bool],
        selected: Option<usize>,
        scroll: &[(usize, [i32; 4])],
        panel: &mut CombatListPanel,
        hovered: Option<usize>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let origin = ui.window_pos();
        panel.bind_list(
            source,
            active_tab,
            rows.iter()
                .zip(executable)
                .map(|(row, &enabled)| (row.definition.id, row.definition.name.as_str(), enabled)),
            selected,
            scroll,
        );
        let frame = panel.prepare(origin, scale, source, active_tab, None, hovered);
        self.paint_list_panel(
            ui,
            panel,
            &frame,
            scale,
            "Battle items",
            0.,
            scroll,
            inspection,
            |index, enabled| {
                super::ui::draw_item_row_text(ui, &rows[index], index, origin, scale, enabled)
            },
            |ctx| {
                if ctx.id == LIST_PANEL {
                    &self.spells.item_panel
                } else {
                    let index = (ctx.id - LIST_TAB_START) as usize;
                    &self.spells.item_tabs[index][usize::from(index == active_tab)]
                }
            },
        );
    }

    pub(super) fn validate_timeline_models(
        &self,
        battle: &BattleState,
        models: &[String; ACTOR_SLOTS],
    ) -> Result<()> {
        for (slot, model) in models.iter().enumerate() {
            if battle.actor(slot).is_some()
                && !self
                    .timeline
                    .markers
                    .contains_key(&model.to_ascii_lowercase())
            {
                bail!("Missing timeline artwork for actor {slot}: {model}");
            }
        }
        Ok(())
    }

    pub(super) fn timeline(
        &self,
        ui: &UiManager,
        models: &[String; ACTOR_SLOTS],
        markers: &[TimelineMarker],
        track: &mut TimelineTrack,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        ui.with_immediate_window(
            "PAL3 native initiative timeline",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([800. * scale, 80. * scale]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                no_focus_on_appearing: true,
                no_inputs: true,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                let mut artwork = [None; ACTOR_SLOTS];
                let frame = track.prepare(
                    origin,
                    scale,
                    markers.iter().filter_map(|marker| {
                        let sprite = self
                            .timeline
                            .markers
                            .get(&models[marker.slot].to_ascii_lowercase())?;
                        artwork[marker.slot] = Some((sprite, marker.tint));
                        Some((marker.slot, marker.rect))
                    }),
                );
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    let (sprite, tint) = if ctx.id == 0 {
                        (&self.timeline.background, u32::MAX)
                    } else {
                        artwork[ctx.id as usize - 1].expect("visible timeline marker has artwork")
                    };
                    // Project both corners from the track origin to preserve native rounding.
                    let rect = ctx.logical_bounds;
                    self.image(
                        imm,
                        sprite,
                        [
                            origin[0] + rect.x * scale,
                            origin[1] + rect.y * scale,
                            origin[0] + (rect.x + rect.width) * scale,
                            origin[1] + (rect.y + rect.height) * scale,
                        ],
                        ctx.logical_size,
                        rgba_color(tint),
                    );
                };
                if let Some(inspection) = inspection {
                    inspection.layer(UiLayerId(1), "Battle timeline", true, |layer| {
                        layer.present_tree(
                            UiTreeId(1),
                            &track.surface,
                            &track.tree,
                            &frame,
                            Some(&painter),
                        );
                    });
                } else {
                    track
                        .tree
                        .paint_frame_with(&track.surface, &frame, &painter);
                }
            },
        );
    }

    pub(super) fn dialog_bubble(
        &self,
        ui: &UiManager,
        anchor_screen: [f32; 2],
        jitter_x: i32,
        text: &str,
        alpha: u8,
        view: &SpeechBubbleView,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if alpha == 0 || text.is_empty() {
            return;
        }
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. || !width.is_finite() || !height.is_finite() {
            return;
        }
        let Some(frame) = view.prepare(anchor_screen, jitter_x, scale) else {
            return;
        };
        let tint_argb = (u32::from(alpha) << 24)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[0]) << 16)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[1]) << 8)
            | u32::from(DIALOG_BUBBLE_COLOR_RGB[2]);
        let uv = bitmap_uv(
            [self.dialog_bubble.width(), self.dialog_bubble.height()],
            DIALOG_BUBBLE_SIZE,
        );
        ui.with_surface(UiDrawLayer::Background, |background| {
            let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                let rect = ctx.bounds;
                self.image_on(
                    background,
                    &self.dialog_bubble,
                    [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                    uv,
                    tint_argb,
                );
                ui.with_game_font(UiGameFontSize::SMALL, || {
                    ui.draw_layer_text(
                        UiDrawLayer::Background,
                        [
                            rect.x + DIALOG_BUBBLE_TEXT_INSET[0] * scale,
                            rect.y + DIALOG_BUBBLE_TEXT_INSET[1] * scale,
                        ],
                        (16. * scale).max(1.),
                        DIALOG_BUBBLE_WRAP_WIDTH * scale,
                        rgba_f32(tint_argb),
                        text,
                    );
                });
            };
            if let Some(inspection) = inspection {
                let layer = inspection.ensure_layer(WORLD_HUD_LAYER, WORLD_HUD_LAYER_NAME, false);
                inspection.layer_mut(layer).present_tree(
                    UiTreeId(0),
                    &view.surface,
                    &view.tree,
                    &frame,
                    Some(&painter),
                );
            } else {
                view.tree.paint_frame_with(&view.surface, &frame, &painter);
            }
        });
    }

    pub(super) fn scene_label(
        &self,
        ui: &UiManager,
        slot: usize,
        text: &str,
        baseline: [i32; 2],
        enemy: Option<&super::battle::PhysicalActor>,
        view: &mut SceneLabelView,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let frame = view.prepare(slot, text, baseline, scale, enemy);
        ui.with_surface(UiDrawLayer::Background, |background| {
            let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                if ctx.id == 0 {
                    super::target_label::draw(ui, text, baseline, scale);
                    return;
                }
                let sprite = &self.hud.statuses[ctx.id as usize - 1];
                let uv = bitmap_uv([sprite.width(), sprite.height()], ctx.logical_size);
                let rect = ctx.bounds;
                self.image_on(
                    background,
                    sprite,
                    [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                    uv,
                    u32::MAX,
                );
            };
            if let Some(inspection) = inspection {
                let layer = inspection.ensure_layer(WORLD_HUD_LAYER, WORLD_HUD_LAYER_NAME, false);
                inspection.layer_mut(layer).present_tree(
                    UiTreeId(slot as u64 + 1),
                    &view.surface,
                    &view.tree,
                    &frame,
                    Some(&painter),
                );
            } else {
                view.tree.paint_frame_with(&view.surface, &frame, &painter);
            }
        });
    }

    fn image(
        &self,
        ui: &ImmediateUi,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        size: [f32; 2],
        tint: u32,
    ) {
        let uv = bitmap_uv([sprite.width(), sprite.height()], size);
        self.image_uv(ui, sprite, rect, uv, tint);
    }

    fn image_uv(
        &self,
        ui: &ImmediateUi,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: u32,
    ) {
        ui.with_window_surface(|surface| self.image_on(surface, sprite, rect, uv, tint));
    }

    fn image_on(
        &self,
        surface: &dyn UiSurface,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: u32,
    ) {
        surface.draw_sprite_tinted(
            radiance::ui::UiSprite::new(UiTextureId(sprite.com_id()), uv),
            UiRect::new(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]),
            rgba_f32(tint),
        );
    }

    pub(super) fn party(
        &self,
        ui: &UiManager,
        hud: &PartyHud,
        battle: &BattleState,
        enabled: [bool; 5],
        view: &mut PartyHudView,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Option<usize> {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let mut selected = None;
        ui.with_immediate_window(
            "PAL3 native party resources",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some([800. * scale, 109. * scale]),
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
                let image = |sprite: &ComRc<ISprite>, rect: [f32; 4], tint| {
                    self.image(
                        imm,
                        sprite,
                        screen(rect),
                        [rect[2] - rect[0], rect[3] - rect[1]],
                        tint,
                    );
                };
                let gauge_image = |sprite: &ComRc<ISprite>, rect: [i32; 4]| {
                    if rect[0] != rect[2] && rect[1] != rect[3] {
                        image(
                            sprite,
                            [
                                rect[0] as f32 + 0.5,
                                rect[1] as f32,
                                rect[2] as f32 + 0.5,
                                rect[3] as f32,
                            ],
                            u32::MAX,
                        );
                    }
                };
                let frame = view.prepare(
                    origin,
                    scale,
                    hud,
                    battle,
                    enabled,
                    self.hud.sword.is_some(),
                );
                let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                    let (slot, part) = view.parts[ctx.id as usize];
                    let row = &hud.rows[slot];
                    let rect = ctx.logical_bounds;
                    let rect = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
                    match part {
                        PartyHudPart::Panel => {
                            image(&self.hud.panels[usize::from(slot != 0)], rect, u32::MAX)
                        }
                        PartyHudPart::Portrait => {
                            let actor = battle
                                .actor(row.role)
                                .expect("visible portrait has an actor");
                            let color = if actor.vitals.current.hp <= 0 {
                                0xff505050
                            } else {
                                [
                                    (2, 0xff399aad),
                                    (3, 0xffde7531),
                                    (1, 0xffa466ea),
                                    (0, 0xff52b66b),
                                    (4, 0xffd6ae5a),
                                ]
                                .into_iter()
                                .find_map(|(index, color)| {
                                    actor.poison.active[index].then_some(color)
                                })
                                .unwrap_or(u32::MAX)
                            };
                            image(&self.portraits[row.role], rect, rgba_color(color));
                        }
                        PartyHudPart::Name => image(&self.hud.names[row.role], rect, u32::MAX),
                        PartyHudPart::Gauge(resource) => {
                            let rect = rect.map(|v| v as i32);
                            let gauge = &row.gauges[resource];
                            gauge_image(&self.hud.bars[0], rect);
                            gauge_image(&self.hud.bars[resource + 1], gauge.fill_rect(rect, false));
                            let [x, y] =
                                party_hud::number_position_for_game(self.game, slot, resource);
                            for (index, digit) in
                                gauge.displayed_value().to_string().bytes().enumerate()
                            {
                                let digit = i32::from(digit) - i32::from(b'0');
                                let column = (digit % 4) as f32;
                                let row = (digit / 4) as f32;
                                let x = x + index as f32 * 12.;
                                self.image_uv(
                                    imm,
                                    &self.hud.number,
                                    screen([x, y - 15.6, x + 12., y]),
                                    [column / 4., row / 3., (column + 1.) / 4., (row + 1.) / 3.],
                                    rgba_color([0xffa0bcfa, 0xfffbe0a2, 0xfffaa8d5][resource]),
                                );
                            }
                        }
                        PartyHudPart::Sword => {
                            let sword = self
                                .hud
                                .sword
                                .as_ref()
                                .expect("visible gauge has Magic Sword artwork");
                            let rect = rect.map(|v| v as i32);
                            gauge_image(&sword[0], rect);
                            gauge_image(&sword[1], hud.sword.fill_rect(rect, true));
                        }
                        PartyHudPart::Status(index) => {
                            image(&self.hud.statuses[index], rect, hud.status_tint)
                        }
                    }
                };
                if let Some(inspection) = inspection {
                    inspection.layer(UiLayerId(2), "Party resources", false, |layer| {
                        layer.present_tree(
                            UiTreeId(1),
                            &view.surface,
                            &view.tree,
                            &frame,
                            Some(&painter),
                        );
                    });
                } else {
                    view.tree.paint_frame_with(&view.surface, &frame, &painter);
                }
                for (node, &(slot, part)) in view.tree.roots().iter().zip(&view.parts) {
                    if !node.visible || !matches!(part, PartyHudPart::Portrait) {
                        continue;
                    }
                    let role = hud.rows[slot].role;
                    let actor = battle.actor(role).expect("visible portrait has an actor");
                    imm.set_cursor_pos([node.rect.x * scale, node.rect.y * scale]);
                    let button = imm.with_disabled(!node.enabled, || {
                        imm.invisible_button(
                            &format!("##battle-role-{role}"),
                            [64. * scale, 82. * scale],
                        )
                    });
                    if button.clicked {
                        selected = Some(role);
                    }
                    if imm.is_item_hovered_when_disabled() {
                        let current = actor.vitals.current;
                        let maximum = actor.vitals.maximum;
                        imm.text_wrapped(format!(
                            "HP {}/{}  Qi {}/{}  MP {}/{}\n{}",
                            current.hp,
                            maximum.hp,
                            current.qi,
                            maximum.qi,
                            current.mp,
                            maximum.mp,
                            if node.enabled { "Ready" } else { "Not ready" },
                        ));
                    }
                }
            },
        );
        selected
    }

    /// Native `CBAIWindow` (`0x51b210`) panel, nameplate, 6 toggles, and confirm button.
    pub(super) fn ai_window(
        &self,
        ui: &ImmediateUi,
        role_slot: usize,
        toggles: [bool; 6],
        scale: f32,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
        selector: &mut Option<AiSelector>,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Option<AiWindowAction> {
        let selector = selector.get_or_insert_with(|| AiSelector::new(self.game));
        let (frame, action) = selector.prepare(
            ui.cursor_screen_pos(),
            scale,
            role_slot,
            toggles,
            |rect| {
                point_in_rect(
                    ui.combat_mouse_pos(),
                    [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                )
            },
            input,
            ok_pressed,
        );
        let art = &self.ai_window;
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let sprite = match ctx.id {
                AI_BACKGROUND => &art.background,
                AI_NAMEPLATE => &art.names[role_slot],
                AI_OK => {
                    &art.ok[match (ctx.hovered, ctx.pressed) {
                        (true, true) => 1,
                        (true, false) => 2,
                        _ => 0,
                    }]
                }
                id => {
                    let index = (id - AI_TOGGLE_START) as usize;
                    &art.toggles[index][usize::from(toggles[index])]
                }
            };
            let rect = ctx.bounds;
            self.image(
                ui,
                sprite,
                [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                ctx.logical_size,
                u32::MAX,
            );
        };
        let AiSelector { tree, surface } = selector;
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), "Battle AI tactics", true, |layer| {
                layer.present_tree(UiTreeId(1), surface, tree, &frame, Some(&painter));
            });
        } else {
            tree.paint_frame_with(surface, &frame, &painter);
        }
        action
    }

    /// Native `CBLineupWindow` (`0x51b710`) background and 5 party role icons across 6 formation slots.
    /// Supports both native drag-and-drop (`0x4de330..0x4de64c`, 1.4x drag scale, max-overlap slot
    /// drop `0x51bab0`) and two-click role-then-slot selection.
    pub(super) fn lineup_window(
        &self,
        ui: &ImmediateUi,
        members: [Option<LineupMember>; 5],
        scale: f32,
        drag_role: &mut Option<usize>,
        drag_offset: &mut [f32; 2],
        selected_role: &mut Option<usize>,
        selector: &mut Option<LineupSelector>,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Option<(usize, i32)> {
        let selector = selector.get_or_insert_with(|| LineupSelector::new(self.game));
        let (frame, swap) = selector.prepare(
            ui.cursor_screen_pos(),
            scale,
            members,
            ui.combat_mouse_pos(),
            ui.combat_mouse_clicked(UiMouseButton::Left),
            ui.combat_mouse_down(UiMouseButton::Left),
            drag_role,
            drag_offset,
            selected_role,
        );
        let drag_role = *drag_role;
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let (sprite, size) = match ctx.id {
                LINEUP_BACKGROUND => (&self.lineup_window.background, ctx.logical_size),
                LINEUP_DRAG => {
                    let role = drag_role.expect("visible lineup drag");
                    (&self.lineup_window.roles[role][0], [40., 38.])
                }
                id => {
                    let role = (id - LINEUP_ROLE_START) as usize;
                    (
                        &self.lineup_window.roles[role][usize::from(!ctx.enabled)],
                        [40., 38.],
                    )
                }
            };
            let rect = ctx.bounds;
            self.image(
                ui,
                sprite,
                [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                size,
                u32::MAX,
            );
        };
        let LineupSelector { tree, surface } = selector;
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), "Battle lineup", true, |layer| {
                layer.present_tree(UiTreeId(1), surface, tree, &frame, Some(&painter));
            });
        } else {
            tree.paint_frame_with(surface, &frame, &painter);
        }
        swap
    }

    /// Native `CBProtectWindow` (`0x51bc70`) background, favorability progress bars
    /// (insets `l=48, r=23, t=11, b=5`), radio-toggle heroine buttons (`0`/`1`/`3`), and OK button.
    pub(super) fn protect_window(
        &self,
        ui: &ImmediateUi,
        battle: &BattleState,
        selected: Option<usize>,
        scale: f32,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
        selector: &mut Option<ProtectSelector>,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Option<ProtectWindowAction> {
        let art = &self.protect_window;
        let selector =
            selector.get_or_insert_with(|| ProtectSelector::new(self.game, art.roles.len()));
        let rows: [(usize, ProtectRow); PROTECT_BAR_RECTS.len()] = std::array::from_fn(|row| {
            let Some(&(slot, _)) = art.roles.get(row) else {
                return (0, ProtectRow::default());
            };
            let actor = battle.actor(slot);
            let alive = actor.is_some_and(|a| a.vitals.current.hp > 0);
            (
                slot,
                ProtectRow {
                    binding: actor.and_then(|a| a.role_id).map(u64::from),
                    alive,
                    selected: alive && selected == Some(slot),
                    favor: actor.map_or(0., |a| (a.favor as f32 / 100.).clamp(0., 1.)),
                },
            )
        });
        let (frame, action) = selector.prepare(
            ui.cursor_screen_pos(),
            scale,
            &rows[..art.roles.len()],
            |rect| {
                point_in_rect(
                    ui.combat_mouse_pos(),
                    [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                )
            },
            input,
            ok_pressed,
        );
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let rect = ctx.bounds;
            let screen = |x, y, w, h| [x, y, x + w, y + h];
            let draw = |sprite, rect: UiRect, size| {
                self.image(
                    ui,
                    sprite,
                    screen(rect.x, rect.y, rect.width, rect.height),
                    size,
                    u32::MAX,
                );
            };
            match ctx.id {
                PROTECT_BACKGROUND => draw(&art.background, rect, ctx.logical_size),
                PROTECT_OK => {
                    let state = match (ctx.hovered, ctx.pressed) {
                        (true, true) => 1,
                        (true, false) => 2,
                        _ => 0,
                    };
                    draw(&art.ok[state], rect, ctx.logical_size);
                }
                id => {
                    let row = ((id - 2) / 2) as usize;
                    let (_, state) = rows[row];
                    if id == ProtectSelector::role_node(row) {
                        let sprite = if state.alive {
                            usize::from(state.selected)
                        } else {
                            2
                        };
                        draw(&art.roles[row].1[sprite], rect, ctx.logical_size);
                    } else {
                        draw(&art.bar_back, rect, ctx.logical_size);
                        self.paint_protect_favor(ui, ctx, state.favor);
                    }
                }
            }
        };
        let ProtectSelector { tree, surface } = selector;
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), "Battle protect", true, |layer| {
                layer.present_tree(UiTreeId(1), surface, tree, &frame, Some(&painter));
            });
        } else {
            tree.paint_frame_with(surface, &frame, &painter);
        }
        action
    }

    fn paint_protect_favor(&self, ui: &ImmediateUi, ctx: UiPaintContext, favor_ratio: f32) {
        let [w, h] = ctx.logical_size;
        // Native 0x51bd58..0x51bd75 insets: left=48, right=23, top=11, bottom=5.
        let fill_left = 48.;
        let fill_top = 11.;
        let fill_right = w - 23.;
        let fill_bottom = h - 5.;
        let fill_width = (fill_right - fill_left) * favor_ratio;
        let [sx, sy] = ctx.scale;
        let screen = |x, y, w, h| {
            [
                ctx.bounds.x + x * sx,
                ctx.bounds.y + y * sy,
                ctx.bounds.x + (x + w) * sx,
                ctx.bounds.y + (y + h) * sy,
            ]
        };
        if fill_width > 0.5 {
            self.image(
                ui,
                &self.protect_window.bar_fill,
                screen(fill_left, fill_top, fill_width, fill_bottom - fill_top),
                [fill_width, fill_bottom - fill_top],
                u32::MAX,
            );
            let ball_w = self.protect_window.bar_ball.width() as f32;
            let ball_h = self.protect_window.bar_ball.height() as f32;
            let ball_x = (fill_left + fill_width - ball_w * 0.5).clamp(fill_left, fill_right);
            let ball_y = (fill_top + fill_bottom - ball_h) * 0.5;
            self.image(
                ui,
                &self.protect_window.bar_ball,
                screen(ball_x, ball_y, ball_w, ball_h),
                [ball_w, ball_h],
                u32::MAX,
            );
        }
    }

    fn command_hovered(ui: &ImmediateUi, scale: f32, wheel: &CommandWheel) -> [bool; 9] {
        let origin = ui.cursor_screen_pos();
        std::array::from_fn(|id| {
            let rect = wheel.bounds(id as u32).scaled(origin, scale);
            point_in_rect(
                ui.combat_mouse_pos(),
                [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
            )
        })
    }

    pub(super) fn command_input(
        &self,
        ui: &ImmediateUi,
        enabled: [bool; 9],
        scale: f32,
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> Option<usize> {
        let wheel = controls.wheel.get_or_insert_with(CommandWheel::new);
        let hovered = Self::command_hovered(ui, scale, wheel);
        controls.update(enabled, hovered, input, permitted)
    }

    /// Native 0x5196c0 (`0x10d`) is created first in `CBControlPanel`, so `0x445c60` reverse child
    /// dispatch only routes input to it when no enabled wheel button (`0x103..0x10c`) is hovered.
    pub(super) fn magic_sword_input(
        &self,
        ui: &ImmediateUi,
        visible: bool,
        enabled: [bool; 9],
        scale: f32,
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> bool {
        let Some(_) = self.magic_sword.as_ref() else {
            controls.magic_sword_state = 0;
            return false;
        };
        let wheel = controls.wheel.get_or_insert_with(CommandWheel::new);
        let blocked_by_wheel = Self::command_hovered(ui, scale, wheel)
            .into_iter()
            .zip(enabled)
            .any(|(hovered, active)| hovered && active);
        let origin = ui.cursor_screen_pos();
        wheel.position_sword(origin, ui.window_pos(), scale);
        let rect = wheel.bounds(MAGIC_SWORD_COMMAND).scaled(origin, scale);
        let [mx, my] = ui.combat_mouse_pos();
        let hovered = rect.contains(mx, my);
        controls.update_magic_sword(visible, hovered, input, permitted && !blocked_by_wheel)
    }

    pub(super) fn retire_command_input(
        &self,
        ui: &UiManager,
        enabled: [bool; 9],
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
    ) -> Option<usize> {
        let [width, height] = ui.combat_display_size();
        let scale = (width / 800.).min(height / 600.);
        let origin = [
            (width - 800. * scale) / 2. + COMMAND_PANEL[0] * scale,
            (height - 600. * scale) / 2. + COMMAND_PANEL[1] * scale,
        ]
        .map(f32::floor);
        let [x, y] = ui.combat_mouse_pos();
        let wheel = controls.wheel.get_or_insert_with(CommandWheel::new);
        let hovered =
            std::array::from_fn(|id| wheel.bounds(id as u32).scaled(origin, scale).contains(x, y));
        controls.update(enabled, hovered, input, true)
    }

    /// Original 0x5196c0 child rectangles relative to the command panel.
    pub(super) fn commands(
        &self,
        ui: &ImmediateUi,
        enabled: [bool; 9],
        scale: f32,
        controls: &mut CommandButtons,
        source: usize,
        sword_visible: bool,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        let origin = ui.cursor_screen_pos();
        let wheel = controls.wheel.get_or_insert_with(CommandWheel::new);
        let hovered = Self::command_hovered(ui, scale, wheel);
        wheel.position_sword(origin, ui.window_pos(), scale);
        let sword =
            (sword_visible && self.magic_sword.is_some()).then_some(controls.magic_sword_state);
        let prepared = wheel.prepare(origin, scale, source, enabled, controls.states, sword);
        prepared.present(self, ui, inspection);
        for (index, enabled) in enabled.into_iter().enumerate() {
            let node = wheel
                .tree
                .node(index as u32)
                .expect("native command wheel node");
            let rect = node.rect.scaled(origin, scale);
            let window = ui.window_pos();
            ui.set_cursor_pos([rect.x - window[0], rect.y - window[1]]);
            ui.with_disabled(!enabled, || {
                ui.invisible_button(
                    &format!("##battle-command-{}", node.name),
                    [rect.width, rect.height],
                );
            });
            if hovered[index] && !enabled {
                ui.text_wrapped("Unavailable: unsupported command or actor is not ready.");
            }
        }
    }
}

fn rgba_color(color: u32) -> u32 {
    (color & 0xff00ff00) | ((color & 0xff) << 16) | ((color >> 16) & 0xff)
}

fn rgba_f32(color: u32) -> [f32; 4] {
    [
        ((color >> 16) & 0xff) as f32 / 255.,
        ((color >> 8) & 0xff) as f32 / 255.,
        (color & 0xff) as f32 / 255.,
        (color >> 24) as f32 / 255.,
    ]
}

fn point_in_rect(point: [f32; 2], rect: [f32; 4]) -> bool {
    point[0] >= rect[0] && point[0] < rect[2] && point[1] >= rect[1] && point[1] < rect[3]
}

#[cfg(test)]
#[path = "ui_skin_tests.rs"]
mod tests;
