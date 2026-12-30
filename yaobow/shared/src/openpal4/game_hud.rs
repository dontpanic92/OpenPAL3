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
    image: Rect,
    scene_label: Rect,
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
    clip: UiRect,
    position: [f32; 2],
}

struct PreparedMinimap {
    art: Rc<MinimapArt>,
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
    origin: [f32; 2],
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
                let [ox, oy] = self.origin;
                paint_map_frame(ui, &self.art.frames, self.art.image, ox, oy, scale);
            } else if ctx.id == self.art.label_id
                && let Some(caption) = &self.caption
            {
                let [x, y] = caption.position;
                let [r, g, b, a] = self.art.scene_color;
                radiance::ui::UiSurface::clip_rect(ui, caption.clip, &mut || {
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
            state: RefCell::new(State::default()),
        })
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
    }

    fn prepare_minimap(
        &self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        viewport: Rect,
        pointer: UiPointer,
        minimap_visible: bool,
    ) -> Option<(PreparedMinimap, Vec<UiEvent>)> {
        let art = self.minimap_art.borrow().clone()?;
        let scale = viewport.w / 800.;
        let [ox, oy] = [
            viewport.x,
            viewport.y + viewport.h - (600. - Self::minimap_offset_y(art.root_height)) * scale,
        ];
        let menu = self.game.inner::<Pal4MenuState>();
        let visible = menu.minimap_surface_visible(minimap_visible);
        let r = art.image;
        let receiver = if visible {
            Rect {
                x: ox + r.x * scale,
                y: oy + r.y * scale,
                w: r.w * scale,
                h: r.h * scale,
            }
        } else {
            Rect::default()
        };
        let crop = Self::minimap_crop_rect(viewport);
        let projection = (receiver.w > 0. && receiver.h > 0. && crop.w > 0.)
            .then(|| self.prepare_minimap_projection(crop, receiver));
        self.map_hint
            .borrow_mut()
            .motion([pointer.x, pointer.y], receiver, |p| menu.minimap_hover(p));

        let mut installed = self.minimap_tree.borrow_mut();
        let retained = installed.as_mut()?;
        let tree = Rc::make_mut(retained);
        self.update_minimap_bindings(state, tree, &art.layout);
        let field_action_nodes = self.field_action_nodes.borrow();
        let hide_field_actions = !self.field_actions_visible.get();
        for node in tree.roots_mut() {
            node.visible = !(hide_field_actions && field_action_nodes.contains(&node.id))
                && !["SceneTimer", "StaticTimer", "ImgMinimap"].contains(&node.name.as_str());
        }
        let (frame, events) = tree.update_frame(ui, [ox, oy], [scale; 2], pointer, None);
        let scene = art.scene_label;
        let caption = if scene.w > 0. && scene.h > 0. {
            let label = self.game.scene_display_name().to_owned();
            (!label.is_empty()).then(|| {
                let size = 12. * scale;
                let left = ox + scene.x * scale;
                let top = oy + scene.y * scale;
                let width = scene.w * scale;
                let height = scene.h * scale;
                let x = ui.pixel_aligned_native(
                    (left + (left + width) - ui.text_width_native(0, size, &label)) / 2.,
                );
                let y = top
                    + ui.pixel_aligned_native((height - ui.text_line_height_native(0, size)) / 2.);
                SceneCaption {
                    label,
                    clip: UiRect::new(left, top, width, height),
                    position: [x, y],
                }
            })
        } else {
            None
        };
        Some((
            PreparedMinimap {
                art,
                tree: retained.clone(),
                frame,
                origin: [ox, oy],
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

    fn minimap_crop_rect(viewport: Rect) -> Rect {
        let scale = viewport.w / 800.;
        let side = 173. * scale;
        Rect {
            x: viewport.x + (2. * scale).trunc(),
            y: viewport.y + (viewport.h - side - 28. * scale).trunc(),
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
                image: art.rect("ImgMinimap"),
                scene_label: art.rect("StaticScene"),
                scene_color: std::array::from_fn(|i| art.color("StaticScene", i as i32)),
                frames: std::array::from_fn(|i| {
                    art.sprite("zhujiemian0", &format!("zyixiakuang{}", i + 1))
                }),
                image_id: layout.window_count() as u32,
                label_id: layout.window_count() as u32 + 1,
            })
        });
        *self.minimap_tree.borrow_mut() = self.minimap_art.borrow().as_ref().map(|art| {
            let mut tree = build_ui_tree(&art.layout);
            let mut image = paint_region(art.image_id, "MinimapProjection", art.image);
            // Authored icons can straddle the crop; only reveal icons use a hard clip.
            image.clip_custom_paint = false;
            tree.push_root(image);
            tree.roots_mut().rotate_right(1);
            let mut label = paint_region(art.label_id, "MinimapSceneCaption", art.scene_label);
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
        if !self.game.available() {
            self.reset_pointer();
            return 0;
        }
        let viewport = Rect::viewport(&ui);
        let (fitted, scale) = viewport.fit(800., 600.);
        if scale <= 0. {
            self.reset_pointer();
            return 0;
        }
        let pointer = UiPointer {
            x: mouse_x,
            y: mouse_y,
            down,
            clicked: press,
            released: release,
            ..UiPointer::default()
        };
        let mut state = self.state.borrow_mut();
        let mut event = 0;
        if let Some((frame, events)) =
            self.prepare_portrait(&ui, &mut state, fitted, scale, pointer)
        {
            for ev in &events {
                if let UiEvent::SoundRequested { sound_id } = ev {
                    radiance::ui::UiSurface::play_sound(&ui, *sound_id);
                }
            }
            frame.paint(&ui);
            for ev in events {
                if let UiEvent::Clicked { name, .. } = ev {
                    match name.as_str() {
                        "BtnRun" => self.game.cycle_field_locomotion(),
                        "BtnSystem" => event = 1,
                        "BtnHelp" if release => event = 2,
                        _ => {}
                    }
                }
            }
        }
        if let Some((frame, events)) =
            self.prepare_minimap(&ui, &mut state, viewport, pointer, minimap_visible)
        {
            let hint = self.prepare_minimap_hint(&ui, viewport.w / 800.);
            for ev in &events {
                if let UiEvent::SoundRequested { sound_id } = ev {
                    radiance::ui::UiSurface::play_sound(&ui, *sound_id);
                }
            }
            frame.paint(&ui);
            for ev in events {
                if let UiEvent::Clicked { name, .. } = ev {
                    match name.as_str() {
                        "BtnMinimap" => event = 3,
                        "BtnSkill" => self
                            .game
                            .inner::<super::menu_state::Pal4MenuState>()
                            .request_field_skill(),
                        "BtnMarker" => self
                            .game
                            .inner::<super::menu_state::Pal4MenuState>()
                            .request_field_signpost(),
                        _ => {}
                    }
                }
            }
            if let Some(hint) = hint {
                hint.paint(&ui);
            }
        }
        event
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
    fn prepared_portrait_replays_the_old_timer_and_does_not_apply_input() {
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
        hud.install(Some(layout));
        let hud = hud.inner::<Pal4GameHud>();
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(1280, 891);
        let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
        let [x, y] = [
            fitted.x + (button.x + button.w * 0.5) * scale,
            fitted.y + (button.y + button.h * 0.5) * scale,
        ];
        let prepare = |pointer| {
            hud.prepare_portrait(&ui, &mut hud.state.borrow_mut(), fitted, scale, pointer)
                .unwrap()
        };
        let record = |frame: &PreparedPortrait| {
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
        let (old_frame, release) = prepare(UiPointer {
            x,
            y,
            released: true,
            ..Default::default()
        });
        assert!(
            release
                .iter()
                .any(|ev| matches!(ev, UiEvent::Clicked { name, .. } if name == "BtnRun"))
        );
        let initial_mode = game.field_locomotion_mode();
        let old_calls = record(&old_frame);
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
        assert!(old_calls.ends_with(&glyph_calls));

        session.borrow().cycle_field_locomotion();
        session.borrow().ui_timer().clear();
        let (new_frame, _) = prepare(UiPointer::default());
        assert_ne!(record(&new_frame), old_calls);
        assert_eq!(record(&old_frame), old_calls);
        assert_ne!(game.field_locomotion_mode(), initial_mode);
        assert_eq!(session.borrow().ui_timer_displayed(), None);
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn prepared_minimap_preserves_projection_and_caption_across_scene_changes() {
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
                )
                .unwrap();
            assert!(events.is_empty());
            assert_eq!(frame.projection.is_some(), visible);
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
                Pal4GameHud::minimap_crop_rect(viewport),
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
