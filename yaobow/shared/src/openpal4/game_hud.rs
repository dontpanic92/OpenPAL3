use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree, UiTreeFrame},
};
use radiance_scripting::comdef::services::{ISprite, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, nine_slice_visual, set_node_sprite};

#[cfg(feature = "agent")]
use super::{
    agent_ui_inspection::{
        BoundsSpace, HudDetails, HudMinimapDetails, HudPortraitDetails, InspectionCollector,
    },
    native_ui::MenuFrameContext,
};
use super::{
    comdef::{IPal4GameHud, IPal4GameHudImpl, IPal4MenuState},
    menu_state::{MinimapHover, Pal4MenuState},
    native_ui::{NativeLayout, Rect, Sprite, hit_button, paint_region},
    scene::FieldReveal,
};

const FIELD_ACTIONS_PARENT: &str = "dituanniudi1";

const PORTRAITS: [&str; 4] = [
    "touxianganniu1",
    "touxianganniua1",
    "touxianganniuc1",
    "touxianganniud1",
];
const PORTRAIT_HOVER: [&str; 4] = [
    "touxianganniu2",
    "touxianganniub2",
    "touxianganniuc2",
    "touxianganniud2",
];
const PORTRAIT_PRESS: [&str; 4] = [
    "touxianganniu3",
    "touxianganniub3",
    "touxianganniuc3",
    "touxianganniud3",
];
const LOCOMOTION_IMAGES: [[&str; 3]; 3] = [
    ["zou", "zou2", "zou3"],
    ["pao", "pao2", "pao3"],
    ["kuaipao", "kuaipao2", "kuaipao3"],
];
const MAP_NORMAL: [&str; 4] = [
    "dituanniuxiangzi1",
    "dituanniuxiangzi2",
    "dituanniuxiangzi4",
    "dituanniuxiangzi3",
];
const MAP_HOVER: [&str; 4] = [
    "dituanniuxiangzi1_2",
    "dituanniuxiangzi2_2",
    "dituanniuxiangzi4_2",
    "dituanniuxiangzi3_2",
];

struct State {
    role: i32,
    hp: i32,
    rage: i32,
    map_role: i32,
    locomotion: i32,
    timer_caption: Option<(i32, Rc<str>)>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            role: -1,
            hp: -1,
            rage: -1,
            map_role: -1,
            locomotion: -1,
            timer_caption: None,
        }
    }
}

#[derive(Default)]
struct MapHint {
    pointer: Option<[f32; 2]>,
    shown: Option<(Rc<str>, [f32; 2], f32)>,
}

impl MapHint {
    fn advance(&mut self, dt: f32) {
        if let Some((_, _, remaining)) = &mut self.shown {
            *remaining -= dt.max(0.);
            if *remaining <= 0. {
                self.shown = None;
            }
        }
    }

    fn motion(
        &mut self,
        pointer: [f32; 2],
        receiver: Rect,
        lookup: impl FnOnce([f32; 2]) -> MinimapHover,
    ) {
        let moved = self.pointer.replace(pointer).is_some_and(|p| p != pointer);
        let [x, y] = pointer;
        if !moved || !receiver.contains(x, y) {
            return;
        }
        match lookup([(x - (receiver.x + 2.)).trunc(), (y - receiver.y).trunc()]) {
            MinimapHover::Miss => self.shown = None,
            MinimapHover::Unlabeled => {}
            MinimapHover::Label(label) => self.shown = Some((label.into(), [x, y - 20.], 4.)),
        }
    }
}

#[derive(Clone)]
struct MapHintArt {
    _layout: ComRc<IUiLayoutHandle>,
    tree: UiTree,
    padding: [f32; 2],
    offset: [f32; 2],
    color: [f32; 4],
    font: i32,
}

struct MinimapArt {
    layout: ComRc<IUiLayoutHandle>,
    root_height: f32,
    scene_color: [f32; 4],
    frames: [Sprite; 8],
    image_id: u32,
    label_id: u32,
}

type MapIcon = (ComRc<ISprite>, [f32; 4], u8);
type RevealIcons = (ComRc<ISprite>, Vec<[f32; 4]>);

struct MapProjection {
    crop: Rect,
    image: Option<(ComRc<ISprite>, Rect)>,
    icons: Vec<MapIcon>,
    reveals: [Option<RevealIcons>; 2],
    arrow: Option<(ComRc<ISprite>, Rect)>,
}

impl MapProjection {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        let crop = self.crop;
        if let Some((image, draw)) = &self.image {
            ui.image_rect(
                image.com_id(),
                draw.x,
                draw.y,
                draw.x + draw.w,
                draw.y + draw.h,
                0.,
                0.,
                1.,
                1.,
            );
        }
        for (sprite, [l, t, r, b], alpha) in &self.icons {
            ui.image_rect_tinted(
                sprite.com_id(),
                crop.x + l,
                crop.y + t,
                crop.x + r,
                crop.y + b,
                0.,
                0.,
                1.,
                1.,
                1.,
                1.,
                1.,
                f32::from(*alpha) / 255.,
            );
        }
        for (sprite, rects) in self.reveals.iter().flatten() {
            radiance::ui::UiSurface::clip_rect(
                ui,
                UiRect::new(crop.x, crop.y, crop.w, crop.h),
                &mut || {
                    for &[l, t, r, b] in rects {
                        ui.image_rect(
                            sprite.com_id(),
                            crop.x + l,
                            crop.y + t,
                            crop.x + r,
                            crop.y + b,
                            0.,
                            0.,
                            1.,
                            1.,
                        );
                    }
                },
            );
        }
        if let Some((arrow, draw)) = &self.arrow {
            ui.image_rect(
                arrow.com_id(),
                draw.x,
                draw.y,
                draw.x + draw.w,
                draw.y + draw.h,
                0.,
                0.,
                1.,
                1.,
            );
        }
    }
}

struct SceneCaption {
    label: String,
    position: [f32; 2],
}

struct PreparedMinimap {
    art: Rc<MinimapArt>,
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
    projection: Option<MapProjection>,
    caption: Option<SceneCaption>,
}

impl PreparedMinimap {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let scale = ctx.scale[0];
            if ctx.id == self.art.image_id
                && let Some(projection) = &self.projection
            {
                projection.paint(ui);
                let bounds = ctx.logical_bounds;
                paint_map_frame(
                    ui,
                    &self.art.frames,
                    Rect {
                        x: 0.,
                        y: 0.,
                        w: bounds.width,
                        h: bounds.height,
                    },
                    ctx.bounds.x,
                    ctx.bounds.y,
                    scale,
                );
            } else if ctx.id == self.art.label_id
                && let Some(caption) = &self.caption
            {
                let [x, y] = caption.position;
                let [r, g, b, a] = self.art.scene_color;
                radiance::ui::UiSurface::clip_rect(ui, ctx.bounds, &mut || {
                    ui.text_at_native(0, x, y, 12. * scale, 0., 0., r, g, b, a, &caption.label);
                });
            }
        });
    }
}

struct PreparedMapHint {
    art: Rc<MapHintArt>,
    frame: UiTreeFrame,
    label: Rc<str>,
}

struct PreparedHud {
    portrait: Option<PreparedPortrait>,
    minimap: Option<PreparedMinimap>,
    hint: Option<PreparedMapHint>,
    leap: Option<super::leap_hud::PreparedLeapHud>,
}

impl PreparedHud {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        if let Some(portrait) = &self.portrait {
            portrait.paint(ui);
        }
        if let Some(minimap) = &self.minimap {
            minimap.paint(ui);
        }
        if let Some(hint) = &self.hint {
            hint.paint(ui);
        }
        if let Some(leap) = &self.leap {
            leap.paint(ui);
        }
    }

    #[cfg(feature = "agent")]
    fn inspect(&self, collector: &mut InspectionCollector<'_>) {
        let portrait = self.portrait.as_ref().map(|portrait| {
            collector.add_screen_layer(
                "hud_portrait",
                &portrait.tree.inspect_frame(&portrait.frame),
                BoundsSpace::Screen,
            );
            portrait.details
        });
        let minimap = self.minimap.as_ref().map(|minimap| {
            collector.add_screen_layer(
                "hud_minimap",
                &minimap.tree.inspect_frame(&minimap.frame),
                BoundsSpace::Screen,
            );
            let projection = minimap.projection.as_ref();
            HudMinimapDetails {
                surface_visible: projection.is_some(),
                projection_bounds: projection.and_then(|projection| {
                    projection
                        .image
                        .as_ref()
                        .map(|(_, rect)| [rect.x, rect.y, rect.w, rect.h])
                }),
                caption: minimap
                    .caption
                    .as_ref()
                    .map(|caption| caption.label.clone()),
                authored_icons: projection.map_or(0, |projection| projection.icons.len()),
                reveal_icons: projection.map_or(0, |projection| {
                    projection
                        .reveals
                        .iter()
                        .flatten()
                        .map(|(_, rects)| rects.len())
                        .sum()
                }),
            }
        });
        let hint = self.hint.as_ref().map(|hint| {
            collector.add_screen_layer(
                "hud_minimap_hint",
                &hint.art.tree.inspect_frame(&hint.frame),
                BoundsSpace::Screen,
            );
            hint.label.to_string()
        });
        if let Some(leap) = &self.leap {
            leap.inspect(collector);
        }
        collector.set_hud_details(HudDetails {
            portrait,
            minimap,
            hint,
        });
    }
}

enum HudAction {
    Sound(u32),
    CycleLocomotion,
    OpenSystem,
    OpenHelp,
    ToggleMinimap,
    UseFieldSkill,
    ShowSignpost,
}

impl HudAction {
    fn from_event(event: UiEvent, release: bool) -> Option<Self> {
        match event {
            UiEvent::SoundRequested { sound_id } => Some(Self::Sound(sound_id)),
            UiEvent::Clicked { name, .. } => match name.as_str() {
                "BtnRun" => Some(Self::CycleLocomotion),
                "BtnSystem" => Some(Self::OpenSystem),
                "BtnHelp" if release => Some(Self::OpenHelp),
                "BtnMinimap" => Some(Self::ToggleMinimap),
                "BtnSkill" => Some(Self::UseFieldSkill),
                "BtnMarker" => Some(Self::ShowSignpost),
                _ => None,
            },
            _ => None,
        }
    }
}

impl PreparedMapHint {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.art.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let scale = ctx.scale[0];
            let [r, g, b, a] = self.art.color;
            ui.text_at_native(
                self.art.font,
                ctx.bounds.x + self.art.offset[0] * scale,
                ctx.bounds.y + self.art.offset[1] * scale,
                13. * scale,
                0.,
                0.,
                r,
                g,
                b,
                a,
                &self.label,
            );
        });
    }
}

struct PortraitArt {
    layout: ComRc<IUiLayoutHandle>,
    timer_id: Option<u32>,
    timer_digits: Vec<(Sprite, f32, f32)>,
}

struct PreparedPortrait {
    art: Rc<PortraitArt>,
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
    origin: [f32; 2],
    timer_caption: Option<Rc<str>>,
    #[cfg(feature = "agent")]
    details: HudPortraitDetails,
}

impl PreparedPortrait {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            if self.art.timer_id == Some(ctx.id)
                && let Some(caption) = &self.timer_caption
            {
                let [ox, oy] = self.origin;
                let scale = ctx.scale[0];
                let digits = &self.art.timer_digits;
                if digits.len() != 10 || caption.starts_with('-') {
                    ui.text_at_size(
                        ctx.bounds.x,
                        ctx.bounds.y,
                        20. * scale,
                        1.,
                        1.,
                        1.,
                        1.,
                        caption,
                    );
                } else {
                    let mut x = ctx.logical_bounds.x;
                    for byte in caption.bytes() {
                        let (sprite, w, h) = &digits[(byte - b'0') as usize];
                        sprite.draw(
                            ui,
                            Rect {
                                x,
                                y: ctx.logical_bounds.y,
                                w: *w,
                                h: *h,
                            },
                            ox,
                            oy,
                            scale,
                        );
                        x += w;
                    }
                }
            }
        });
    }
}

pub(crate) struct Pal4GameHud {
    game: ComRc<IPal4MenuState>,
    portrait_art: RefCell<Option<Rc<PortraitArt>>>,
    portrait_tree: RefCell<Option<Rc<UiTree>>>,
    minimap_tree: RefCell<Option<Rc<UiTree>>>,
    field_action_nodes: RefCell<Vec<u32>>,
    field_actions_visible: Rc<Cell<bool>>,
    minimap_art: RefCell<Option<Rc<MinimapArt>>>,
    map_hint: RefCell<MapHint>,
    map_hint_art: RefCell<Option<Rc<MapHintArt>>>,
    leap: RefCell<Option<super::leap_hud::LeapHud>>,
    state: RefCell<State>,
}

ComObject_Pal4GameHud!(super::Pal4GameHud);

impl Pal4GameHud {
    pub fn create(game: ComRc<IPal4MenuState>) -> ComRc<IPal4GameHud> {
        ComRc::from_object(Self {
            game,
            portrait_art: RefCell::new(None),
            portrait_tree: RefCell::new(None),
            minimap_tree: RefCell::new(None),
            field_action_nodes: RefCell::new(Vec::new()),
            field_actions_visible: Rc::new(Cell::new(true)),
            minimap_art: RefCell::new(None),
            map_hint: RefCell::new(MapHint::default()),
            map_hint_art: RefCell::new(None),
            leap: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    pub(super) fn install_leap(
        &self,
        portrait: Option<ComRc<IUiLayoutHandle>>,
        charge: Option<ComRc<IUiLayoutHandle>>,
    ) {
        *self.leap.borrow_mut() = Some(super::leap_hud::LeapHud::new(
            NativeLayout(portrait),
            NativeLayout(charge),
        ));
    }

    pub(super) fn install_minimap_hint(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        *self.map_hint_art.borrow_mut() = layout.map(|layout| {
            let mut frame = UiNode::new(0, "ImgFrame", UiRect::default(), ControlKind::Panel);
            frame.visual = nine_slice_visual(&layout, "duihuakuang0", "miniblank", 4.);
            frame.custom_paint = true;
            let mut tree = UiTree::default();
            tree.push_root(frame);
            let art = NativeLayout(Some(layout.clone()));
            let frame = art.rect("ImgFrame");
            let edit = art.rect("EditMessage");
            // The native resize preserves the frame/edit size difference (0x00549b30).
            let padding = [frame.w - edit.w + 7., frame.h - edit.h + 1.];
            let offset = [edit.x - frame.x, edit.y - frame.y];
            let color = std::array::from_fn(|i| art.color("EditMessage", i as i32));
            let font = i32::from(art.property("EditMessage", "Font") != "systemBold");
            Rc::new(MapHintArt {
                _layout: layout,
                tree,
                padding,
                offset,
                color,
                font,
            })
        });
    }

    pub(super) fn advance_minimap_hint(&self, dt: f32) {
        self.map_hint.borrow_mut().advance(dt);
    }

    fn prepare_minimap_hint(&self, ui: &ComRc<IUiHost>, scale: f32) -> Option<PreparedMapHint> {
        let hint = self.map_hint.borrow();
        let (label, [x, y], _) = hint.shown.as_ref()?;
        let mut installed = self.map_hint_art.borrow_mut();
        let art = installed.as_mut()?;
        let size = 13. * scale;
        let w = ui.text_width_native(art.font, size, label) + art.padding[0] * scale;
        let h = ui.text_line_height_native(art.font, size) + art.padding[1] * scale;
        let origin = [x - w / 2., y - h / 2.];
        let bounds = UiRect::new(0., 0., w / scale, h / scale);
        if art.tree.roots()[0].rect != bounds {
            Rc::make_mut(art).tree.roots_mut()[0].rect = bounds;
        }
        Some(PreparedMapHint {
            art: art.clone(),
            frame: art.tree.artwork_frame(origin, scale, None, None),
            label: label.clone(),
        })
    }

    fn bind_field_actions(&self) {
        let visibility = if self.portrait_art.borrow().is_some() {
            Rc::downgrade(&self.field_actions_visible)
        } else {
            Default::default()
        };
        self.game
            .inner::<super::menu_state::Pal4MenuState>()
            .attach_portrait_field_actions(visibility);
    }

    fn update_portrait_bindings(
        &self,
        state: &mut State,
        tree: &mut UiTree,
        layout: &ComRc<IUiLayoutHandle>,
    ) {
        let role = self.game.leader();
        let Ok(index) = usize::try_from(role) else {
            return;
        };
        if index >= 4 {
            return;
        }
        let mode = self.game.field_locomotion_mode();
        if state.locomotion != mode {
            if let Some(images) = LOCOMOTION_IMAGES.get(mode as usize) {
                for (i, image) in images.iter().enumerate() {
                    set_node_sprite(tree, layout, "BtnRun", i as i32, "zhujiemian0", image);
                }
            }
            state.locomotion = mode;
        }
        if state.role != role {
            set_node_sprite(
                tree,
                layout,
                "BtnSystem",
                0,
                "zhujiemian0",
                PORTRAITS[index],
            );
            set_node_sprite(
                tree,
                layout,
                "BtnSystem",
                1,
                "zhujiemian0",
                PORTRAIT_HOVER[index],
            );
            set_node_sprite(
                tree,
                layout,
                "BtnSystem",
                2,
                "zhujiemian0",
                PORTRAIT_PRESS[index],
            );
            state.role = role;
        }
        let hp = self.game.member_value(role, 1);
        let max_hp = self.game.member_value(role, 2);
        let step = if max_hp <= 0 {
            0
        } else {
            (hp * 10 / max_hp).clamp(0, 9)
        };
        if state.hp != step {
            set_node_sprite(
                tree,
                layout,
                "ImgHpMask",
                0,
                "zhujiemian0",
                &format!("hp{step}"),
            );
            state.hp = step;
        }
        let rage = (self.game.member_value(role, 16) / 10).clamp(0, 9);
        if state.rage != rage {
            set_node_sprite(
                tree,
                layout,
                "ImgRageMask",
                0,
                "zhujiemian0",
                &format!("mp{rage}"),
            );
            state.rage = rage;
        }
    }

    fn prepare_portrait(
        &self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        fitted: Rect,
        scale: f32,
        pointer: UiPointer,
    ) -> Option<(PreparedPortrait, Vec<UiEvent>)> {
        let art = self.portrait_art.borrow().clone()?;
        let mut tree = self.portrait_tree.borrow_mut();
        let tree = tree.as_mut()?;
        let controls = Rc::make_mut(tree);
        self.update_portrait_bindings(state, controls, &art.layout);
        let timer = art
            .timer_id
            .and_then(|_| self.game.inner::<Pal4MenuState>().ui_timer_displayed());
        if state.timer_caption.as_ref().map(|(value, _)| *value) != timer {
            state.timer_caption = timer.map(|value| (value, Rc::from(value.to_string())));
        }
        if let Some(node) = art.timer_id.and_then(|id| controls.node_mut(id)) {
            node.visible = timer.is_some();
        }
        let origin = [fitted.x, fitted.y];
        let (frame, events) = controls.update_frame(ui, origin, [scale; 2], pointer, None);
        Some((
            PreparedPortrait {
                art,
                tree: tree.clone(),
                frame,
                origin,
                timer_caption: state.timer_caption.as_ref().map(|(_, text)| text.clone()),
                #[cfg(feature = "agent")]
                details: HudPortraitDetails {
                    leader: state.role,
                    hp_step: state.hp,
                    rage_step: state.rage,
                    locomotion: state.locomotion,
                    timer,
                },
            },
            events,
        ))
    }

    fn update_minimap_bindings(
        &self,
        state: &mut State,
        tree: &mut UiTree,
        layout: &ComRc<IUiLayoutHandle>,
    ) {
        let role = self.game.leader();
        let Ok(index) = usize::try_from(role) else {
            return;
        };
        if index >= 4 || state.map_role == role {
            return;
        }
        set_node_sprite(
            tree,
            layout,
            "BtnSkill",
            0,
            "zhujiemian0",
            MAP_NORMAL[index],
        );
        set_node_sprite(tree, layout, "BtnSkill", 1, "zhujiemian0", MAP_HOVER[index]);
        set_node_sprite(
            tree,
            layout,
            "BtnSkill",
            2,
            "zhujiemian0",
            MAP_NORMAL[index],
        );
        state.map_role = role;
    }

    pub(super) fn reset_pointer(&self) {
        if let Some(tree) = self.portrait_tree.borrow_mut().as_mut() {
            Rc::make_mut(tree).reset_pointer();
        }
        if let Some(tree) = self.minimap_tree.borrow_mut().as_mut() {
            Rc::make_mut(tree).reset_pointer();
        }
        if let Some(leap) = self.leap.borrow().as_ref() {
            leap.reset();
        }
    }

    #[cfg(feature = "agent")]
    pub(super) fn clear_inspection(&self) {
        if let Some(agent) = self
            .game
            .inner::<Pal4MenuState>()
            .ui_inspection
            .borrow_mut()
            .as_mut()
        {
            agent.clear_frame();
        }
    }
    fn prepare_minimap(
        &self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        viewport: Rect,
        pointer: UiPointer,
        minimap_visible: bool,
        hover: impl FnOnce([f32; 2]) -> MinimapHover,
    ) -> Option<(PreparedMinimap, Vec<UiEvent>)> {
        let art = self.minimap_art.borrow().clone()?;
        let scale = viewport.w / 800.;
        let [ox, oy] = [
            viewport.x,
            viewport.y + viewport.h - (600. - Self::minimap_offset_y(art.root_height)) * scale,
        ];
        let mut installed = self.minimap_tree.borrow_mut();
        let retained = installed.as_mut()?;
        let tree = Rc::make_mut(retained);
        self.update_minimap_bindings(state, tree, &art.layout);
        let field_action_nodes = self.field_action_nodes.borrow();
        let hide_field_actions = !self.field_actions_visible.get();
        for node in tree.roots_mut() {
            if node.id != art.image_id && node.id != art.label_id {
                node.visible = !(hide_field_actions && field_action_nodes.contains(&node.id))
                    && !["SceneTimer", "StaticTimer", "ImgMinimap"].contains(&node.name.as_str());
            }
        }
        let menu = self.game.inner::<Pal4MenuState>();
        let mut receiver = Rect::default();
        let projection = menu
            .minimap_surface_visible(minimap_visible)
            .then(|| {
                let logical = tree.screen_rect(art.image_id, [0.; 2], 1.)?;
                let bounds = tree.screen_rect(art.image_id, [ox, oy], scale)?;
                let crop = Self::minimap_crop_rect(viewport, bounds, logical, scale);
                if crop.w <= 0. {
                    return None;
                }
                receiver = Rect {
                    x: bounds.x,
                    y: bounds.y,
                    w: bounds.width,
                    h: bounds.height,
                };
                Some(self.prepare_minimap_projection(crop, receiver))
            })
            .flatten();
        self.map_hint
            .borrow_mut()
            .motion([pointer.x, pointer.y], receiver, hover);
        let caption = tree
            .screen_rect(art.label_id, [ox, oy], scale)
            .filter(|bounds| bounds.width > 0. && bounds.height > 0.)
            .and_then(|bounds| {
                let label = self.game.scene_display_name().to_owned();
                if label.is_empty() {
                    return None;
                }
                let size = 12. * scale;
                let UiRect {
                    x: left,
                    y: top,
                    width,
                    height,
                } = bounds;
                let x = ui.pixel_aligned_native(
                    (left + (left + width) - ui.text_width_native(0, size, &label)) / 2.,
                );
                let y = top
                    + ui.pixel_aligned_native((height - ui.text_line_height_native(0, size)) / 2.);
                Some(SceneCaption {
                    label,
                    position: [x, y],
                })
            });
        if let Some(node) = tree.node_mut(art.image_id) {
            node.visible = projection.is_some();
        }
        if let Some(node) = tree.node_mut(art.label_id) {
            node.visible = caption.is_some();
        }
        let (frame, events) = tree.update_frame(ui, [ox, oy], [scale; 2], pointer, None);
        Some((
            PreparedMinimap {
                art,
                tree: retained.clone(),
                frame,
                projection,
                caption,
            },
            events,
        ))
    }

    /// Bottom-left Y offset of `minimap.xml` on the 800×600 HUD canvas
    /// (`pal4_dump.exe` `0x00478590..0x004785f4`: `(0, screen_h - root_h)`).
    fn minimap_offset_y(root_h: f32) -> f32 {
        let h = if root_h > 0. { root_h } else { 203. };
        (600. - h).max(0.)
    }

    fn minimap_crop_rect(viewport: Rect, bounds: UiRect, logical: UiRect, scale: f32) -> Rect {
        // The native 173px crop is inset into the authored 176px square.
        let side = (logical.width.min(logical.height) - 3.) * scale;
        Rect {
            x: viewport.x + (bounds.x - viewport.x + 2. * scale).trunc(),
            y: viewport.y + (bounds.y - viewport.y + 2. * scale).trunc(),
            w: side.trunc(),
            h: side.trunc(),
        }
    }

    fn prepare_minimap_projection(&self, crop: Rect, receiver: Rect) -> MapProjection {
        use super::menu_state::MINIMAP_ICON_SIZE;

        let menu = self.game.inner::<Pal4MenuState>();
        menu.prepare_minimap_crop(crop.w as u32);
        let mut projection = MapProjection {
            crop,
            image: None,
            icons: Vec::new(),
            reveals: [None, None],
            arrow: None,
        };
        if let Some(image) = self.game.minimap_texture() {
            let projected = self.game.minimap_viewport(8) > 0.5;
            projection.image = Some((image, if projected { crop } else { receiver }));
            projection.icons = menu.authored_minimap_icon_draws();
            projection.reveals = [FieldReveal::Ore, FieldReveal::Treasure]
                .map(|reveal| menu.field_reveal_minimap_icons(reveal));
            if projected && let Some(arrow) = self.game.minimap_actor_icon() {
                let half = MINIMAP_ICON_SIZE / 2.;
                let cx = crop.x + (crop.w / 2.).trunc();
                let cy = crop.y + (crop.h / 2.).trunc();
                projection.arrow = Some((
                    arrow,
                    Rect {
                        x: cx - half,
                        y: cy - half,
                        w: MINIMAP_ICON_SIZE,
                        h: MINIMAP_ICON_SIZE,
                    },
                ));
            }
        }
        projection
    }

    fn prepare_frame(
        &self,
        ui: &ComRc<IUiHost>,
        viewport: Rect,
        fitted: Rect,
        scale: f32,
        pointer: UiPointer,
        minimap_visible: bool,
        dt: f32,
    ) -> (PreparedHud, Vec<HudAction>) {
        let mut state = self.state.borrow_mut();
        let (portrait, portrait_events) = self
            .prepare_portrait(ui, &mut state, fitted, scale, pointer)
            .map_or_else(Default::default, |(frame, events)| (Some(frame), events));
        let (minimap, minimap_events) = self
            .prepare_minimap(
                ui,
                &mut state,
                viewport,
                pointer,
                minimap_visible,
                |point| self.game.inner::<Pal4MenuState>().minimap_hover(point),
            )
            .map_or_else(Default::default, |(frame, events)| (Some(frame), events));
        let hint = minimap
            .as_ref()
            .and_then(|_| self.prepare_minimap_hint(ui, viewport.w / 800.));
        let leap = self.leap.borrow().as_ref().and_then(|leap| {
            leap.prepare(
                viewport,
                fitted,
                scale,
                self.game.inner::<Pal4MenuState>().leap_hud.get(),
                dt,
            )
        });
        let actions = portrait_events
            .into_iter()
            .chain(minimap_events)
            .filter_map(|event| HudAction::from_event(event, pointer.released))
            .collect();
        (
            PreparedHud {
                portrait,
                minimap,
                hint,
                leap,
            },
            actions,
        )
    }

    fn commit(&self, actions: Vec<HudAction>, mut play_sound: impl FnMut(u32)) -> i32 {
        let menu = self.game.inner::<Pal4MenuState>();
        let mut event = 0;
        for action in actions {
            match action {
                HudAction::Sound(id) => play_sound(id),
                HudAction::CycleLocomotion => self.game.cycle_field_locomotion(),
                HudAction::OpenSystem => event = 1,
                HudAction::OpenHelp => event = 2,
                HudAction::ToggleMinimap => event = 3,
                HudAction::UseFieldSkill => menu.request_field_skill(),
                HudAction::ShowSignpost => menu.request_field_signpost(),
            }
        }
        event
    }
}

fn paint_map_frame(
    ui: &ComRc<IUiHost>,
    frames: &[Sprite; 8],
    r: Rect,
    ox: f32,
    oy: f32,
    scale: f32,
) {
    let (lw, rw, th, bh) = (13., 12., 11., 4.);
    let rects = [
        Rect {
            x: r.x,
            y: r.y,
            w: lw,
            h: th,
        },
        Rect {
            x: r.x + r.w - rw,
            y: r.y,
            w: rw,
            h: th,
        },
        Rect {
            x: r.x,
            y: r.y + r.h - bh,
            w: lw,
            h: bh,
        },
        Rect {
            x: r.x + r.w - rw,
            y: r.y + r.h - bh,
            w: rw,
            h: bh,
        },
        Rect {
            x: r.x + lw,
            y: r.y,
            w: (r.w - lw - rw).max(0.),
            h: th,
        },
        Rect {
            x: r.x + r.w - rw,
            y: r.y + th,
            w: rw,
            h: (r.h - th - bh).max(0.),
        },
        Rect {
            x: r.x + lw,
            y: r.y + r.h - bh,
            w: (r.w - lw - rw).max(0.),
            h: bh,
        },
        Rect {
            x: r.x,
            y: r.y + th,
            w: lw,
            h: (r.h - th - bh).max(0.),
        },
    ];
    for (frame, rect) in frames.iter().zip(rects) {
        frame.draw(ui, rect, ox, oy, scale);
    }
}

impl IPal4GameHudImpl for Pal4GameHud {
    fn install(&self, portrait: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(portrait.clone());
        let timer = art.rect("StaticTimer");
        let timer_id = art
            .find("StaticTimer")
            .filter(|_| timer.w > 0. && timer.h > 0.)
            .map(|id| id as u32);
        *self.portrait_tree.borrow_mut() = portrait.as_ref().map(|layout| {
            let mut tree = build_ui_tree(layout);
            for node in tree.roots_mut() {
                node.visible = [
                    "youshang",
                    "xuecao",
                    "BtnSystem",
                    "ImgHpMask",
                    "ImgRageMask",
                    "zoupaoanniudi",
                    "BtnRun",
                    "BtnHelp",
                ]
                .contains(&node.name.as_str());
            }
            if let Some(id) = art.find("BtnHelp") {
                // The hit-only Help region takes priority where it overlaps the portrait.
                let button = hit_button(id as u32, "BtnHelp", art.rect("BtnHelp"));
                let roots = tree.roots_mut();
                if let Some(index) = roots.iter().position(|node| node.name == "BtnHelp") {
                    roots[index] = button;
                    roots[index..].rotate_left(1);
                } else {
                    tree.push_root(button);
                }
            }
            if let Some(id) = timer_id {
                let mut node = paint_region(id, "StaticTimer", timer);
                // Native digits are not clipped to the layout's timer rectangle.
                node.clip_custom_paint = false;
                let roots = tree.roots_mut();
                if let Some(index) = roots.iter().position(|node| node.id == id) {
                    roots[index] = node;
                    roots[index..].rotate_left(1);
                } else {
                    tree.push_root(node);
                }
            }
            Rc::new(tree)
        });
        let font = art.property("StaticTimer", "Font");
        let digits = art.bitmap_font(&font);
        if !font.is_empty() && digits.is_empty() {
            log::warn!("PAL4 UI timer: cannot load portrait bitmap font '{font}'");
        }
        *self.portrait_art.borrow_mut() = portrait.map(|layout| {
            Rc::new(PortraitArt {
                layout,
                timer_id,
                timer_digits: digits,
            })
        });
        self.bind_field_actions();
        let mut state = self.state.borrow_mut();
        state.role = -1;
        state.hp = -1;
        state.rage = -1;
        state.locomotion = -1;
    }
    fn install_minimap(&self, minimap: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(minimap.clone());
        *self.minimap_art.borrow_mut() = minimap.as_ref().map(|layout| {
            Rc::new(MinimapArt {
                layout: layout.clone(),
                root_height: art.rect("Root").h,
                scene_color: std::array::from_fn(|i| art.color("StaticScene", i as i32)),
                frames: std::array::from_fn(|i| {
                    art.sprite("zhujiemian0", &format!("zyixiakuang{}", i + 1))
                }),
                image_id: layout.window_count() as u32,
                label_id: layout.window_count() as u32 + 1,
            })
        });
        *self.minimap_tree.borrow_mut() = self.minimap_art.borrow().as_ref().map(|installed| {
            let mut tree = build_ui_tree(&installed.layout);
            let mut image = paint_region(
                installed.image_id,
                "MinimapProjection",
                art.rect("ImgMinimap"),
            );
            // Authored icons can straddle the crop; only reveal icons use a hard clip.
            image.clip_custom_paint = false;
            tree.push_root(image);
            tree.roots_mut().rotate_right(1);
            let mut label = paint_region(
                installed.label_id,
                "MinimapSceneCaption",
                art.rect("StaticScene"),
            );
            label.clip_custom_paint = false;
            tree.push_root(label);
            Rc::new(tree)
        });
        // The draw tree is flat; use the layout ancestry for the whole group.
        let mut nodes = self.field_action_nodes.borrow_mut();
        nodes.clear();
        if let (Some(layout), Some(parent)) = (&minimap, art.find(FIELD_ACTIONS_PARENT)) {
            for id in 0..layout.window_count() {
                let mut ancestor = id;
                while ancestor >= 0 {
                    if ancestor == parent {
                        nodes.push(id as u32);
                        break;
                    }
                    ancestor = layout.window_parent(ancestor);
                }
            }
        }
        self.field_actions_visible.set(
            !art.property(FIELD_ACTIONS_PARENT, "Visible")
                .eq_ignore_ascii_case("false"),
        );
        self.bind_field_actions();
        self.state.borrow_mut().map_role = -1;
    }

    fn paint(
        &self,
        ui: ComRc<IUiHost>,
        mouse_x: f32,
        mouse_y: f32,
        down: bool,
        press: bool,
        release: bool,
        minimap_visible: bool,
    ) -> i32 {
        let pointer = UiPointer {
            x: mouse_x,
            y: mouse_y,
            down,
            clicked: press,
            released: release,
            ..UiPointer::default()
        };
        self.paint_field(&ui, pointer, minimap_visible, 0.)
    }
}

impl Pal4GameHud {
    pub(super) fn paint_field(
        &self,
        ui: &ComRc<IUiHost>,
        pointer: UiPointer,
        minimap_visible: bool,
        dt: f32,
    ) -> i32 {
        let viewport = Rect::viewport(ui);
        let (fitted, scale) = viewport.fit(800., 600.);
        if !self.game.available() || scale <= 0. {
            self.reset_pointer();
            #[cfg(feature = "agent")]
            self.clear_inspection();
            return 0;
        }
        let (frame, actions) =
            self.prepare_frame(ui, viewport, fitted, scale, pointer, minimap_visible, dt);
        frame.paint(ui);
        #[cfg(feature = "agent")]
        if let Some(agent) = self
            .game
            .inner::<Pal4MenuState>()
            .ui_inspection
            .borrow_mut()
            .as_mut()
        {
            let context = MenuFrameContext {
                ui,
                origin: [fitted.x, fitted.y],
                scale,
                pointer,
                clock: 0.,
            };
            let mut collector =
                InspectionCollector::new(context, self.game.active_tab(), false, false);
            frame.inspect(&mut collector);
            collector.publish(agent);
        }
        self.commit(actions, |id| radiance::ui::UiSurface::play_sound(ui, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn field_help_requires_a_captured_release_in_the_current_hud() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::{
            gameplay::GameplayCatalog, platforms::tests::UnrenderedFactory, session::Pal4Session,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache, ui_host_recording::RecordingUiHost,
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout =
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/portrait.xml", cache).unwrap();
        let rect = NativeLayout(Some(layout.clone())).rect("BtnHelp");
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let game = Pal4MenuState::create(Rc::new(RefCell::new(session)));
        game.inner::<Pal4MenuState>().set_available(true);
        let hud = Pal4GameHud::create(game);
        hud.install(Some(layout));
        let inner = hud.inner::<Pal4GameHud>();
        assert!(rect.w > 0. && rect.h > 0.);
        let (recording, ui) = RecordingUiHost::create();
        for (w, h) in [(800, 600), (1440, 900)] {
            recording.set_display_size(w, h);
            let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
            let inside = [
                fitted.x + (rect.x + rect.w / 2.) * scale,
                fitted.y + (rect.y + rect.h / 2.) * scale,
            ];
            let outside = [-1., -1.];
            let frame = |[x, y]: [f32; 2], down, press, release| {
                hud.paint(ui.clone(), x, y, down, press, release, false)
            };
            assert_eq!(frame(outside, true, true, false), 0);
            assert_eq!(frame(inside, false, false, true), 0);
            assert_eq!(frame(inside, true, true, false), 0);
            assert_eq!(frame(outside, false, false, true), 0);
            assert_eq!(frame(inside, true, true, false), 0);
            inner.reset_pointer();
            assert_eq!(frame(inside, false, false, true), 0);
            assert_eq!(frame(inside, true, true, false), 0);
            assert_eq!(frame(inside, false, false, true), 2);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn prepared_hud_replays_after_state_changes_without_committing_input() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::{
            gameplay::GameplayCatalog, platforms::tests::UnrenderedFactory, session::Pal4Session,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let load = |name| UiLayoutHandle::try_create(&vfs, name, cache.clone()).unwrap();
        let layout = load("/gamedata/ui/layouts/portrait.xml");
        let art = NativeLayout(Some(layout.clone()));
        let button = art.rect("BtnRun");
        let timer = art.rect("StaticTimer");
        let digits = art.bitmap_font(&art.property("StaticTimer", "Font"));
        assert_eq!(digits.len(), 10);
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let session = Rc::new(RefCell::new(session));
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        let hud = Pal4GameHud::create(game.clone());
        hud.install(Some(layout.clone()));
        hud.install_minimap(Some(load("/gamedata/ui/layouts/minimap.xml")));
        let hud = hud.inner::<Pal4GameHud>();
        hud.install_minimap_hint(Some(load("/gamedata/ui/layouts/minimaphintWindow.xml")));
        hud.install_leap(
            Some(layout),
            Some(load("/gamedata/ui/layouts/JumpHintWindow.xml")),
        );
        let leap = &game.inner::<Pal4MenuState>().leap_hud;
        leap.set(super::super::leap_hud::LeapHudState {
            hint: Some([0.25, 0.5]),
            charge: Some(0.75),
        });
        let mut tree = hud.portrait_tree.borrow_mut();
        let run = Rc::make_mut(tree.as_mut().unwrap())
            .find_mut("BtnRun")
            .unwrap();
        let ControlKind::Button { click_sound, .. } = &mut run.kind else {
            panic!("BtnRun must be a button")
        };
        *click_sound = Some(42);
        drop(tree);
        session
            .borrow_mut()
            .state_mut()
            .set_scene("Q09".into(), "Q09".into());
        hud.map_hint.borrow_mut().shown = Some(("Old hint".into(), [200., 400.], 4.));
        let (recording, ui) = RecordingUiHost::create();
        recording.set_char_size(12., 13.);
        recording.set_display_size(1280, 891);
        let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
        let [x, y] = [
            fitted.x + (button.x + button.w * 0.5) * scale,
            fitted.y + (button.y + button.h * 0.5) * scale,
        ];
        let prepare = |pointer| {
            let viewport = Rect::viewport(&ui);
            let (fitted, scale) = viewport.fit(800., 600.);
            hud.prepare_frame(&ui, viewport, fitted, scale, pointer, true, 0.)
        };
        let record = |frame: &PreparedHud| {
            recording.calls.borrow_mut().clear();
            frame.paint(&ui);
            std::mem::take(&mut *recording.calls.borrow_mut())
        };
        session.borrow().ui_timer().start(120, "expiry".into());
        prepare(UiPointer {
            x,
            y,
            clicked: true,
            down: true,
            ..Default::default()
        });
        let (old_frame, actions) = prepare(UiPointer {
            x,
            y,
            released: true,
            ..Default::default()
        });
        assert!(matches!(
            actions.as_slice(),
            [HudAction::Sound(42), HudAction::CycleLocomotion]
        ));
        let initial_mode = game.field_locomotion_mode();
        let old_calls = record(&old_frame);
        let hint_index = old_calls
            .iter()
            .position(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Old hint"))
            .unwrap();
        let leap_calls = &old_calls[hint_index + 1..];
        assert_eq!(leap_calls.len(), 4);
        assert!(
            leap_calls
                .iter()
                .all(|call| matches!(call, UiCall::ImageRect { .. }))
        );
        let old_scene = game.scene_display_name().to_owned();
        assert!(
            old_calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == &old_scene))
        );
        assert_eq!(game.field_locomotion_mode(), initial_mode);
        assert_eq!(session.borrow().ui_timer_displayed(), Some(120));

        let mut glyph_x = timer.x;
        for index in [1, 2, 0] {
            let (sprite, w, h) = &digits[index];
            sprite.draw(
                &ui,
                Rect {
                    x: glyph_x,
                    y: timer.y,
                    w: *w,
                    h: *h,
                },
                fitted.x,
                fitted.y,
                scale,
            );
            glyph_x += w;
        }
        let glyph_calls = std::mem::take(&mut *recording.calls.borrow_mut());
        assert_eq!(glyph_calls.len(), 3);
        old_frame.portrait.as_ref().unwrap().paint(&ui);
        let portrait_calls = std::mem::take(&mut *recording.calls.borrow_mut());
        assert!(portrait_calls.ends_with(&glyph_calls));
        assert!(old_calls.starts_with(&portrait_calls));
        assert_eq!(record(&old_frame), old_calls);
        assert_eq!(game.field_locomotion_mode(), initial_mode);
        let mut sounds = Vec::new();
        hud.commit(actions, |id| sounds.push(id));
        let committed_mode = game.field_locomotion_mode();
        assert_ne!(committed_mode, initial_mode);
        session.borrow().ui_timer().clear();
        session.borrow_mut().state_mut().set_leader(1);
        session
            .borrow_mut()
            .state_mut()
            .set_scene("Q01".into(), "Q01".into());
        hud.advance_minimap_hint(4.);
        leap.set(Default::default());
        recording.set_display_size(1440, 900);
        let (new_frame, _) = prepare(UiPointer::default());
        let leader_art = |frame: &PreparedHud| {
            frame
                .portrait
                .as_ref()
                .unwrap()
                .tree
                .find("BtnSystem")
                .unwrap()
                .state_visuals
                .as_ref()
                .unwrap()
                .normal
                .clone()
        };
        assert_ne!(leader_art(&old_frame), leader_art(&new_frame));
        assert!(new_frame.portrait.as_ref().unwrap().timer_caption.is_none());
        let new_calls = record(&new_frame);
        let new_scene = game.scene_display_name().to_owned();
        assert_ne!(old_scene, new_scene);
        assert!(
            new_calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == &new_scene))
        );
        assert!(new_frame.hint.is_none());
        assert!(new_frame.leap.is_none());
        assert_eq!(record(&old_frame), old_calls);
        assert_eq!(sounds, [42]);
        assert_eq!(game.leader(), 1);
        assert_eq!(game.field_locomotion_mode(), committed_mode);
        assert!(!session.borrow().take_pending_field_skill());
        assert!(!session.borrow().take_pending_field_signpost());
        assert_eq!(session.borrow().ui_timer_displayed(), None);

        #[cfg(feature = "agent")]
        {
            use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};

            let inspection = &game.inner::<Pal4MenuState>().ui_inspection;
            leap.set(super::super::leap_hud::LeapHudState {
                hint: Some([0.5, 0.5]),
                charge: Some(1.),
            });
            inspection.borrow_mut().get_or_insert_default();
            session.borrow().ui_timer().start(90, "expiry".into());
            hud.map_hint.borrow_mut().shown = Some(("New hint".into(), [200., 400.], 4.));
            let inspect = |visible| {
                hud.paint(ui.clone(), -1., -1., false, false, false, visible);
                let mut inspection = inspection.borrow_mut();
                let agent = inspection.as_mut().unwrap();
                let AgentResponse::UiInspection(snapshot) =
                    agent.dispatch(AgentCommand::InspectUi, -1, false, false)
                else {
                    panic!("expected the painted field HUD");
                };
                snapshot
            };
            let snapshot = inspect(true);
            assert_eq!(snapshot["tab"], -1);
            assert_eq!(snapshot["hud"]["portrait"]["leader"], 1);
            assert_eq!(snapshot["hud"]["portrait"]["timer"], 90);
            assert_eq!(snapshot["hud"]["minimap"]["caption"], new_scene);
            assert_eq!(snapshot["hud"]["minimap"]["surface_visible"], true);
            assert_eq!(snapshot["hud"]["hint"], "New hint");
            let visible_nodes = |snapshot: &serde_json::Value, layer, name| {
                snapshot["nodes"].as_array().unwrap().iter().any(|node| {
                    node["layer"] == layer && node["name"] == name && node["visible"] == true
                })
            };
            assert!(visible_nodes(&snapshot, "hud_minimap_hint", "ImgFrame"));
            assert!(visible_nodes(&snapshot, "hud_leap", "ImgJumpHint"));
            assert!(visible_nodes(&snapshot, "hud_leap", "nenliangtiao"));
            assert!(!visible_nodes(&snapshot, "hud_leap", "ImgProgess"));
            let projection = snapshot["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "hud_minimap" && node["name"] == "MinimapProjection")
                .unwrap();
            let highlight_projection = || {
                inspection.borrow_mut().as_mut().unwrap().dispatch(
                    AgentCommand::HighlightUi(UiHighlightParams::Set {
                        layer: "hud_minimap".into(),
                        id: serde_json::from_value(projection["id"].clone()).unwrap(),
                        tree_index: Some(
                            serde_json::from_value(projection["tree_index"].clone()).unwrap(),
                        ),
                    }),
                    -1,
                    false,
                    false,
                )
            };
            assert!(matches!(highlight_projection(), AgentResponse::Ok));
            hud.advance_minimap_hint(4.);
            leap.set(Default::default());
            let hidden = inspect(false);
            assert_eq!(hidden["hud"]["minimap"]["surface_visible"], false);
            assert!(hidden["hud"]["hint"].is_null());
            assert!(
                !hidden["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|node| node["layer"] == "hud_leap")
            );
            assert!(!visible_nodes(&hidden, "hud_minimap", "MinimapProjection"));
            assert!(visible_nodes(&hidden, "hud_minimap", "BtnMinimap"));
            assert!(visible_nodes(&hidden, "hud_minimap", "MinimapSceneCaption"));
            assert!(matches!(highlight_projection(), AgentResponse::Error(_)));
            game.inner::<Pal4MenuState>().set_available(false);
            hud.paint(ui.clone(), -1., -1., false, false, false, true);
            assert!(!matches!(
                inspection.borrow_mut().as_mut().unwrap().dispatch(
                    AgentCommand::InspectUi,
                    -1,
                    false,
                    false
                ),
                AgentResponse::UiInspection(_)
            ));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn prepared_minimap_geometry_visibility_and_replay_follow_retained_nodes() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::{
            gameplay::GameplayCatalog, platforms::tests::UnrenderedFactory, session::Pal4Session,
        };
        use radiance_scripting::services::{
            sprite::SpriteUploader,
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let uploader = SpriteUploader::new(&cache.borrow());
        let sprite = uploader.upload(vec![255; 4], 1, 1).unwrap();
        let marker = uploader.upload(vec![255; 4], 1, 1).unwrap();
        let layout =
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/minimap.xml", cache).unwrap();
        let art = NativeLayout(Some(layout.clone()));
        let scene = art.rect("StaticScene");
        let color = std::array::from_fn(|i| art.color("StaticScene", i as i32));
        assert!(scene.w > 0. && scene.h > 0.);
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let session = Rc::new(RefCell::new(session));
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        let hud = Pal4GameHud::create(game.clone());
        hud.install_minimap(Some(layout));
        let (recording, ui) = RecordingUiHost::create();
        recording.set_char_size(12., 13.);
        let mut labels = Vec::new();
        let mut frames = Vec::new();
        let inner = hud.inner::<Pal4GameHud>();
        for (map, block, w, h) in [("Q09", "Q09", 800, 600), ("Q01", "Q01", 1440, 900)] {
            session
                .borrow_mut()
                .state_mut()
                .set_scene(map.into(), block.into());
            let label = game.scene_display_name().to_owned();
            recording.set_display_size(w, h);
            recording.calls.borrow_mut().clear();
            let visible = frames.is_empty();
            let (mut frame, events) = inner
                .prepare_minimap(
                    &ui,
                    &mut inner.state.borrow_mut(),
                    Rect::viewport(&ui),
                    UiPointer::default(),
                    visible,
                    |_| unreachable!("stationary pointer must not request a minimap hint"),
                )
                .unwrap();
            assert!(events.is_empty());
            assert_eq!(frame.projection.is_some(), visible);
            assert_eq!(
                frame.tree.node(frame.art.image_id).unwrap().visible,
                visible
            );
            assert!(frame.tree.node(frame.art.label_id).unwrap().visible);
            if let Some(projection) = frame.projection.as_mut() {
                // Stand-ins for resources that normally come from the loaded field.
                projection.image = Some((sprite.clone(), projection.crop));
                projection
                    .icons
                    .push((marker.clone(), [-4., 1., 12., 17.], 128));
                projection.reveals[0] = Some((marker.clone(), vec![[-4., 1., 12., 17.]]));
            }
            frame.paint(&ui);

            let scale = w as f32 / 800.;
            let origin_y = h as f32 - art.rect("Root").h * scale;
            let clip = [
                scene.x * scale,
                origin_y + scene.y * scale,
                (scene.x + scene.w) * scale,
                origin_y + (scene.y + scene.h) * scale,
            ];
            let calls = recording.calls.borrow();
            if visible {
                assert!(matches!(
                    &calls[..6],
                    [
                        UiCall::ImageRect { texture_com_id: image, .. },
                        UiCall::TintedImageRect { texture_com_id: icon, rect, color, .. },
                        UiCall::ClipRect { x0, y0, x1, y1 },
                        UiCall::BodyEnter("clip_rect"),
                        UiCall::ImageRect { texture_com_id: reveal, .. },
                        UiCall::BodyExit("clip_rect"),
                    ] if *image == sprite.com_id()
                        && *icon == marker.com_id()
                        && *reveal == marker.com_id()
                        && rect[0] == -2.
                        && color[3] == 128. / 255.
                        && [*x0, *y0, *x1, *y1] == [2., 399., 175., 572.]
                ));
            }
            assert!(calls.iter().any(|call| matches!(
                call, UiCall::ClipRect { x0, y0, x1, y1 }
                if [*x0, *y0, *x1, *y1].into_iter().zip(clip).all(|(a, b)| (a - b).abs() < 0.001)
            )));
            assert!(matches!(
                &calls[calls.len() - 2..],
                [UiCall::TextAt { s, r, g, b, a, .. }, UiCall::BodyExit("clip_rect")]
                if s == &label && [*r, *g, *b, *a] == color
            ));
            labels.push(label);
            frames.push((frame, calls.clone()));
        }
        assert_ne!(labels[0], labels[1]);
        recording.calls.borrow_mut().clear();
        frames[0].0.paint(&ui);
        assert_eq!(*recording.calls.borrow(), frames[0].1);

        recording.set_display_size(800, 600);
        let prepare = |pointer, visible, hover: &mut dyn FnMut([f32; 2]) -> MinimapHover| {
            inner
                .prepare_minimap(
                    &ui,
                    &mut inner.state.borrow_mut(),
                    Rect::viewport(&ui),
                    pointer,
                    visible,
                    hover,
                )
                .unwrap()
        };
        let mut no_hover = |_| panic!("hidden or vacated minimap region must not query a hint");
        let (unmoved, _) = prepare(UiPointer::default(), true, &mut no_hover);
        recording.calls.borrow_mut().clear();
        unmoved.paint(&ui);
        let before_move = std::mem::take(&mut *recording.calls.borrow_mut());
        {
            let mut installed = inner.minimap_tree.borrow_mut();
            let tree = Rc::make_mut(installed.as_mut().unwrap());
            tree.find_mut("MinimapProjection").unwrap().rect.x += 240.;
            tree.find_mut("MinimapSceneCaption").unwrap().rect.y -= 20.;
        }
        prepare(
            UiPointer::new([10., 410.], false, false),
            true,
            &mut no_hover,
        );
        let (mut moved, _) = prepare(
            UiPointer::new([250., 410.], false, false),
            true,
            &mut |point| {
                assert_eq!(point, [8., 13.]);
                MinimapHover::Label("Moved marker".into())
            },
        );
        assert_eq!(
            inner
                .map_hint
                .borrow()
                .shown
                .as_ref()
                .map(|(label, anchor, _)| (&**label, *anchor)),
            Some(("Moved marker", [250., 390.])),
        );
        let projection = moved.projection.as_mut().unwrap();
        assert_eq!(
            projection.crop,
            Rect {
                x: 242.,
                y: 399.,
                w: 173.,
                h: 173.
            }
        );
        projection.image = Some((sprite.clone(), projection.crop));
        recording.calls.borrow_mut().clear();
        moved.paint(&ui);
        let calls = recording.calls.borrow();
        assert!(
            matches!(calls[0], UiCall::ImageRect { texture_com_id, x0: 242., y0: 399., .. }
            if texture_com_id == sprite.com_id())
        );
        assert!(matches!(
            calls[1],
            UiCall::ImageRect {
                x0: 240.,
                y0: 397.,
                x1: 253.,
                y1: 408.,
                ..
            }
        ));
        let caption_tail = |calls: &[UiCall]| match &calls[calls.len() - 5..] {
            [
                UiCall::ClipRect { x0, y0, x1, y1 },
                UiCall::BodyEnter("clip_rect"),
                UiCall::NativeTextStyle { .. },
                UiCall::TextAt { x, y, s, .. },
                UiCall::BodyExit("clip_rect"),
            ] => ([*x0, *y0, *x1, *y1], [*x, *y], s.clone()),
            tail => panic!("expected clipped scene caption, got {tail:?}"),
        };
        let ([left, top, right, bottom], [text_x, text_y], label) = caption_tail(&before_move);
        let (clip, text, moved_label) = caption_tail(&calls);
        assert_eq!(clip, [left, top - 20., right, bottom - 20.]);
        assert_eq!(text, [text_x, text_y - 20.]);
        assert_eq!(moved_label, label);
        drop(calls);

        prepare(
            UiPointer::new([251., 410.], false, false),
            false,
            &mut no_hover,
        );
        let compass = art.rect("BtnMinimap");
        let x = compass.x + compass.w / 2.;
        let y = 397. + compass.y + compass.h / 2.;
        prepare(UiPointer::new([x, y], true, true), false, &mut no_hover);
        let (hidden, events) = prepare(
            UiPointer {
                x,
                y,
                released: true,
                ..Default::default()
            },
            false,
            &mut no_hover,
        );
        assert!(events.into_iter().any(|event| matches!(
            HudAction::from_event(event, true),
            Some(HudAction::ToggleMinimap)
        )));
        assert!(!hidden.tree.node(hidden.art.image_id).unwrap().visible);
        recording.calls.borrow_mut().clear();
        hidden.paint(&ui);
        let calls = recording.calls.borrow();
        assert!(calls.iter().any(|call| matches!(
            call,
            UiCall::ImageRect { .. } | UiCall::TintedImageRect { .. }
        )));
        assert!(
            calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == &labels[1]))
        );
        assert!(!calls.iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                x0: 240.,
                y0: 397.,
                ..
            }
        )));
    }

    #[test]
    fn minimap_anchors_to_bottom_left_of_800x600_canvas() {
        assert_eq!(Pal4GameHud::minimap_offset_y(203.), 397.);
        assert_eq!(Pal4GameHud::minimap_offset_y(0.), 397.);
        assert_eq!(Pal4GameHud::minimap_offset_y(700.), 0.);
    }

    #[test]
    fn minimap_drawable_crop_matches_retail_resolutions() {
        for ((w, h), (x, y, side)) in [
            ((800., 600.), (2., 399., 173.)),
            ((1024., 768.), (2., 510., 221.)),
            ((1280., 720.), (3., 398., 276.)),
            ((1920., 1080.), (4., 597., 415.)),
        ] {
            let viewport = Rect {
                w,
                h,
                ..Rect::default()
            };
            assert_eq!(
                Pal4GameHud::minimap_crop_rect(
                    viewport,
                    UiRect::new(
                        0.,
                        h - 203. * (w / 800.),
                        176. * (w / 800.),
                        176. * (w / 800.)
                    ),
                    UiRect::new(0., 0., 176., 176.),
                    w / 800.,
                ),
                Rect {
                    x,
                    y,
                    w: side,
                    h: side
                }
            );
        }
    }

    #[test]
    fn minimap_hint_restarts_only_on_labeled_motion_and_expires_after_leaving() {
        let receiver = Rect {
            x: 0.,
            y: 397.,
            w: 176.,
            h: 176.,
        };
        let mut hint = MapHint::default();
        hint.motion([5., 404.], receiver, |_| unreachable!());
        hint.motion([1.5, 405.9], receiver, |p| {
            assert_eq!(p, [0., 8.]);
            MinimapHover::Label("Shop".into())
        });
        assert_eq!(hint.shown, Some(("Shop".into(), [1.5, 385.9], 4.)));
        hint.advance(2.);
        hint.motion([1.5, 405.9], receiver, |_| unreachable!());
        hint.motion([3., 406.], receiver, |_| MinimapHover::Unlabeled);
        assert_eq!(hint.shown.as_ref().unwrap().2, 2.);
        hint.motion([4., 406.], receiver, |_| MinimapHover::Label("Inn".into()));
        hint.motion([190., 406.], receiver, |_| unreachable!());
        hint.advance(3.75);
        assert_eq!(hint.shown.as_ref().unwrap().2, 0.25);
        hint.advance(0.25);
        assert!(hint.shown.is_none());
        hint.motion([4., 406.], receiver, |_| MinimapHover::Label("Inn".into()));
        hint.motion([5., 406.], receiver, |_| MinimapHover::Miss);
        assert!(hint.shown.is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn minimap_hint_paints_the_stock_frame_and_label_at_the_cursor_anchor() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::{
            gameplay::GameplayCatalog, platforms::tests::UnrenderedFactory, session::Pal4Session,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout =
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/minimaphintWindow.xml", cache)
                .unwrap();
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let hud = Pal4GameHud::create(Pal4MenuState::create(Rc::new(RefCell::new(session))));
        let hud = hud.inner::<Pal4GameHud>();
        hud.install_minimap_hint(Some(layout));
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        recording.set_char_size(12., 13.);
        let label = "游戏操作";
        hud.map_hint.borrow_mut().shown = Some((label.into(), [100., 400.], 4.));
        let frame = hud.prepare_minimap_hint(&ui, 1.).unwrap();
        frame.paint(&ui);
        let calls = recording.calls.borrow();
        assert_eq!(
            calls
                .iter()
                .filter(|call| matches!(
                    call,
                    UiCall::ImageRect { .. } | UiCall::TintedImageRect { .. }
                ))
                .count(),
            9
        );
        let width = ui.text_width_native(0, 13., label) + 13.;
        let height = ui.text_line_height_native(0, 13.) + 5.;
        assert!(matches!(
            calls.last().unwrap(), UiCall::TextAt { x, y, r, g, b, a, s, .. }
            if *x == 106. - width / 2. && *y == 403. - height / 2.
                && [*r, *g, *b, *a] == [251. / 255., 1., 216. / 255., 1.]
                && s == label
        ));
        let original = calls.clone();
        drop(calls);
        hud.advance_minimap_hint(4.);
        assert!(hud.prepare_minimap_hint(&ui, 1.).is_none());
        hud.map_hint.borrow_mut().shown = Some(("Inn".into(), [200., 300.], 4.));
        let next = hud.prepare_minimap_hint(&ui, 1.).unwrap();
        recording.calls.borrow_mut().clear();
        next.paint(&ui);
        assert_ne!(*recording.calls.borrow(), original);
        recording.calls.borrow_mut().clear();
        frame.paint(&ui);
        assert_eq!(*recording.calls.borrow(), original);
    }
}
