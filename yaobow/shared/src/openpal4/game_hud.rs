use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use crate::loaders::cegui::ui_tree::{build_ui_tree, nine_slice_visual, set_node_sprite};

use super::{
    comdef::{IPal4GameHud, IPal4GameHudImpl, IPal4MenuState},
    menu_state::{MinimapHover, Pal4MenuState},
    native_ui::{NativeLayout, Rect, Sprite, hit_button},
    scene::FieldReveal,
    ui_action::ui_action,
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
}
impl Default for State {
    fn default() -> Self {
        Self {
            role: -1,
            hp: -1,
            rage: -1,
            map_role: -1,
            locomotion: -1,
        }
    }
}

#[derive(Default)]
struct MapHint {
    pointer: Option<[f32; 2]>,
    shown: Option<(String, [f32; 2], f32)>,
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
            MinimapHover::Label(label) => self.shown = Some((label, [x, y - 20.], 4.)),
        }
    }
}

struct MapHintArt {
    _layout: NativeLayout,
    tree: UiTree,
    padding: [f32; 2],
    offset: [f32; 2],
    color: [f32; 4],
    font: i32,
}

pub(crate) struct Pal4GameHud {
    game: ComRc<IPal4MenuState>,
    portrait: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    minimap: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    portrait_tree: RefCell<Option<UiTree>>,
    minimap_tree: RefCell<Option<UiTree>>,
    field_action_nodes: RefCell<Vec<u32>>,
    field_actions_visible: Rc<Cell<bool>>,
    frames: RefCell<Vec<Sprite>>,
    map_hint: RefCell<MapHint>,
    map_hint_art: RefCell<Option<MapHintArt>>,
    timer_digits: RefCell<Vec<(Sprite, f32, f32)>>,
    state: RefCell<State>,
}

ComObject_Pal4GameHud!(super::Pal4GameHud);

impl Pal4GameHud {
    pub fn create(game: ComRc<IPal4MenuState>) -> ComRc<IPal4GameHud> {
        ComRc::from_object(Self {
            game,
            portrait: RefCell::new(None),
            minimap: RefCell::new(None),
            portrait_tree: RefCell::new(None),
            minimap_tree: RefCell::new(None),
            field_action_nodes: RefCell::new(Vec::new()),
            field_actions_visible: Rc::new(Cell::new(true)),
            frames: RefCell::new(Vec::new()),
            map_hint: RefCell::new(MapHint::default()),
            map_hint_art: RefCell::new(None),
            timer_digits: RefCell::new(Vec::new()),
            state: RefCell::new(State::default()),
        })
    }

    fn portrait(&self) -> NativeLayout {
        NativeLayout(self.portrait.borrow().clone())
    }
    fn minimap(&self) -> NativeLayout {
        NativeLayout(self.minimap.borrow().clone())
    }

    pub(super) fn install_minimap_hint(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        *self.map_hint_art.borrow_mut() = layout.map(|layout| {
            let mut frame = UiNode::new(0, "ImgFrame", UiRect::default(), ControlKind::Panel);
            frame.visual = nine_slice_visual(&layout, "duihuakuang0", "miniblank", 4.);
            let mut tree = UiTree::default();
            tree.push_root(frame);
            let art = NativeLayout(Some(layout));
            let frame = art.rect("ImgFrame");
            let edit = art.rect("EditMessage");
            // The native resize preserves the frame/edit size difference (0x00549b30).
            let padding = [frame.w - edit.w + 7., frame.h - edit.h + 1.];
            let offset = [edit.x - frame.x, edit.y - frame.y];
            let color = std::array::from_fn(|i| art.color("EditMessage", i as i32));
            let font = i32::from(art.property("EditMessage", "Font") != "systemBold");
            MapHintArt {
                _layout: art,
                tree,
                padding,
                offset,
                color,
                font,
            }
        });
    }

    pub(super) fn advance_minimap_hint(&self, dt: f32) {
        self.map_hint.borrow_mut().advance(dt);
    }

    fn paint_minimap_hint(&self, ui: &ComRc<IUiHost>, scale: f32) {
        let hint = self.map_hint.borrow();
        let mut art = self.map_hint_art.borrow_mut();
        let (Some((label, [x, y], _)), Some(art)) = (&hint.shown, art.as_mut()) else {
            return;
        };
        let size = 13. * scale;
        let w = ui.text_width_native(art.font, size, label) + art.padding[0] * scale;
        let h = ui.text_line_height_native(art.font, size) + art.padding[1] * scale;
        let origin = [x - w / 2., y - h / 2.];
        art.tree.roots_mut()[0].rect = UiRect::new(0., 0., w / scale, h / scale);
        art.tree.render(ui, origin, scale, UiPointer::default());
        let [r, g, b, a] = art.color;
        ui.text_at_native(
            art.font,
            origin[0] + art.offset[0] * scale,
            origin[1] + art.offset[1] * scale,
            size,
            0.,
            0.,
            r,
            g,
            b,
            a,
            label,
        );
    }

    fn bind_field_actions(&self) {
        let visibility = if self.portrait.borrow().is_some() {
            Rc::downgrade(&self.field_actions_visible)
        } else {
            Default::default()
        };
        self.game
            .inner::<super::menu_state::Pal4MenuState>()
            .attach_portrait_field_actions(visibility);
    }

    fn draw_timer(&self, ui: &ComRc<IUiHost>, portrait: &NativeLayout, fitted: Rect, scale: f32) {
        let Some(value) = self
            .game
            .inner::<super::menu_state::Pal4MenuState>()
            .ui_timer_displayed()
        else {
            return;
        };
        let rect = portrait.rect("StaticTimer");
        if rect.w <= 0. || rect.h <= 0. {
            return;
        }
        let caption = value.to_string();
        let digits = self.timer_digits.borrow();
        if digits.len() != 10 || value < 0 {
            ui.text_at_size(
                fitted.x + rect.x * scale,
                fitted.y + rect.y * scale,
                20. * scale,
                1.,
                1.,
                1.,
                1.,
                &caption,
            );
            return;
        }
        let mut x = rect.x;
        for byte in caption.bytes() {
            let (sprite, w, h) = &digits[(byte - b'0') as usize];
            sprite.draw(
                ui,
                Rect {
                    x,
                    y: rect.y,
                    w: *w,
                    h: *h,
                },
                fitted.x,
                fitted.y,
                scale,
            );
            x += w;
        }
    }

    fn prepare_portrait(&self, state: &mut State) {
        let role = self.game.leader();
        let Ok(index) = usize::try_from(role) else {
            return;
        };
        if index >= 4 {
            return;
        }
        let layout = self.portrait.borrow().clone();
        let (Some(layout), mut tree_guard) = (layout, self.portrait_tree.borrow_mut()) else {
            return;
        };
        let Some(tree) = tree_guard.as_mut() else {
            return;
        };
        let mode = self.game.field_locomotion_mode();
        if state.locomotion != mode {
            if let Some(images) = LOCOMOTION_IMAGES.get(mode as usize) {
                for (i, image) in images.iter().enumerate() {
                    set_node_sprite(tree, &layout, "BtnRun", i as i32, "zhujiemian0", image);
                }
            }
            state.locomotion = mode;
        }
        if state.role != role {
            set_node_sprite(
                tree,
                &layout,
                "BtnSystem",
                0,
                "zhujiemian0",
                PORTRAITS[index],
            );
            set_node_sprite(
                tree,
                &layout,
                "BtnSystem",
                1,
                "zhujiemian0",
                PORTRAIT_HOVER[index],
            );
            set_node_sprite(
                tree,
                &layout,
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
                &layout,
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
                &layout,
                "ImgRageMask",
                0,
                "zhujiemian0",
                &format!("mp{rage}"),
            );
            state.rage = rage;
        }
    }

    fn prepare_minimap(&self, state: &mut State) {
        let role = self.game.leader();
        let Ok(index) = usize::try_from(role) else {
            return;
        };
        if index >= 4 || state.map_role == role {
            return;
        }
        let layout = self.minimap.borrow().clone();
        let (Some(layout), mut tree_guard) = (layout, self.minimap_tree.borrow_mut()) else {
            return;
        };
        let Some(tree) = tree_guard.as_mut() else {
            return;
        };
        set_node_sprite(
            tree,
            &layout,
            "BtnSkill",
            0,
            "zhujiemian0",
            MAP_NORMAL[index],
        );
        set_node_sprite(
            tree,
            &layout,
            "BtnSkill",
            1,
            "zhujiemian0",
            MAP_HOVER[index],
        );
        set_node_sprite(
            tree,
            &layout,
            "BtnSkill",
            2,
            "zhujiemian0",
            MAP_NORMAL[index],
        );
        state.map_role = role;
    }

    pub(super) fn reset_pointer(&self) {
        for tree in [&self.portrait_tree, &self.minimap_tree] {
            if let Some(tree) = tree.borrow_mut().as_mut() {
                tree.reset_pointer();
            }
        }
    }

    fn draw(
        ui: &ComRc<IUiHost>,
        tree: &mut Option<UiTree>,
        portrait: bool,
        hidden_nodes: &[u32],
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
    ) -> Vec<UiEvent> {
        let Some(tree) = tree.as_mut() else {
            return Vec::new();
        };
        for node in tree.roots_mut() {
            node.visible = if portrait {
                [
                    "youshang",
                    "xuecao",
                    "BtnSystem",
                    "ImgHpMask",
                    "ImgRageMask",
                    "zoupaoanniudi",
                    "BtnRun",
                    "BtnHelp",
                ]
                .contains(&node.name.as_str())
            } else {
                !hidden_nodes.contains(&node.id)
                    && !["SceneTimer", "StaticTimer", "ImgMinimap"].contains(&node.name.as_str())
            };
        }
        tree.render(ui, origin, scale, pointer)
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

    fn map(
        &self,
        ui: &ComRc<IUiHost>,
        art: &NativeLayout,
        origin: [f32; 2],
        scale: f32,
        crop: Rect,
    ) {
        use super::menu_state::MINIMAP_ICON_SIZE;

        let [ox, oy] = origin;
        let r = art.rect("ImgMinimap");
        if r.w <= 0. || r.h <= 0. || crop.w <= 0. {
            return;
        }
        let menu = self.game.inner::<Pal4MenuState>();
        menu.prepare_minimap_crop(crop.w as u32);
        if let Some(image) = self.game.minimap_texture() {
            let projected = self.game.minimap_viewport(8) > 0.5;
            let draw = if projected {
                crop
            } else {
                Rect {
                    x: ox + r.x * scale,
                    y: oy + r.y * scale,
                    w: r.w * scale,
                    h: r.h * scale,
                }
            };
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
            for (sprite, [l, t, r, b], alpha) in menu.authored_minimap_icon_draws() {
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
                    f32::from(alpha) / 255.,
                );
            }
            for reveal in [FieldReveal::Ore, FieldReveal::Treasure] {
                let Some((sprite, rects)) = menu.field_reveal_minimap_icons(reveal) else {
                    continue;
                };
                let paint_ui = ui.clone();
                ui.clip_rect(
                    crop.x,
                    crop.y,
                    crop.x + crop.w,
                    crop.y + crop.h,
                    ui_action(move || {
                        for &[l, t, r, b] in &rects {
                            paint_ui.image_rect(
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
                    }),
                );
            }
            if projected {
                if let Some(arrow) = self.game.minimap_actor_icon() {
                    let half = MINIMAP_ICON_SIZE / 2.;
                    let cx = crop.x + (crop.w / 2.).trunc();
                    let cy = crop.y + (crop.h / 2.).trunc();
                    ui.image_rect(
                        arrow.com_id(),
                        cx - half,
                        cy - half,
                        cx + half,
                        cy + half,
                        0.,
                        0.,
                        1.,
                        1.,
                    );
                }
            }
        }
        let frames = self.frames.borrow();
        if frames.len() == 8 {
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
    }
}

impl IPal4GameHudImpl for Pal4GameHud {
    fn install(&self, portrait: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(portrait.clone());
        *self.portrait_tree.borrow_mut() = portrait.as_ref().map(|layout| {
            let mut tree = build_ui_tree(layout);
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
            tree
        });
        let font = art.property("StaticTimer", "Font");
        let digits = art.bitmap_font(&font);
        if !font.is_empty() && digits.is_empty() {
            log::warn!("PAL4 UI timer: cannot load portrait bitmap font '{font}'");
        }
        *self.timer_digits.borrow_mut() = digits;
        *self.portrait.borrow_mut() = portrait;
        self.bind_field_actions();
        let mut state = self.state.borrow_mut();
        state.role = -1;
        state.hp = -1;
        state.rage = -1;
        state.locomotion = -1;
    }
    fn install_minimap(&self, minimap: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(minimap.clone());
        let frames = (1..=8)
            .map(|i| art.sprite("zhujiemian0", &format!("zyixiakuang{i}")))
            .collect();
        *self.frames.borrow_mut() = frames;
        *self.minimap_tree.borrow_mut() = minimap.as_ref().map(build_ui_tree);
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
        *self.minimap.borrow_mut() = minimap;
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
        let portrait = self.portrait();
        self.prepare_portrait(&mut state);
        let mut event = 0;
        for ev in Self::draw(
            &ui,
            &mut self.portrait_tree.borrow_mut(),
            true,
            &[],
            [fitted.x, fitted.y],
            scale,
            pointer,
        ) {
            if let UiEvent::Clicked { name, .. } = ev {
                match name.as_str() {
                    "BtnRun" => self.game.cycle_field_locomotion(),
                    "BtnSystem" => event = 1,
                    "BtnHelp" if release => event = 2,
                    _ => {}
                }
            }
        }
        self.draw_timer(&ui, &portrait, fitted, scale);
        let map = self.minimap();
        if map.0.is_some() {
            // Retail (`pal4_dump.exe` `0x00478590..0x004785f4`) anchors
            // `minimap.xml` (Root 265×203) to the bottom-left corner:
            // `(0, screen_h - minimap_h)`.
            let map_scale = viewport.w / 800.;
            let root_height = map.rect("Root").h;
            let map_oy =
                viewport.y + viewport.h - (600. - Self::minimap_offset_y(root_height)) * map_scale;
            let menu = self.game.inner::<Pal4MenuState>();
            let visible = menu.minimap_surface_visible(minimap_visible);
            let receiver = if visible {
                self.map(
                    &ui,
                    &map,
                    [viewport.x, map_oy],
                    map_scale,
                    Self::minimap_crop_rect(viewport),
                );
                let r = map.rect("ImgMinimap");
                Rect {
                    x: viewport.x + r.x * map_scale,
                    y: map_oy + r.y * map_scale,
                    w: r.w * map_scale,
                    h: r.h * map_scale,
                }
            } else {
                Rect::default()
            };
            self.map_hint
                .borrow_mut()
                .motion([mouse_x, mouse_y], receiver, |p| menu.minimap_hover(p));
            self.prepare_minimap(&mut state);
            let field_action_nodes = self.field_action_nodes.borrow();
            let hidden = if self.field_actions_visible.get() {
                &[][..]
            } else {
                &field_action_nodes[..]
            };
            for ev in Self::draw(
                &ui,
                &mut self.minimap_tree.borrow_mut(),
                false,
                hidden,
                [viewport.x, map_oy],
                map_scale,
                pointer,
            ) {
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
            let scene = map.rect("StaticScene");
            if scene.w > 0. && scene.h > 0. {
                let name = self.game.scene_display_name().to_owned();
                if !name.is_empty() {
                    let size = 12. * map_scale;
                    let left = viewport.x + scene.x * map_scale;
                    let top = map_oy + scene.y * map_scale;
                    let right = left + scene.w * map_scale;
                    let bottom = top + scene.h * map_scale;
                    let tx = ui.pixel_aligned_native(
                        (left + right - ui.text_width_native(0, size, &name)) / 2.,
                    );
                    let ty = top
                        + ui.pixel_aligned_native(
                            (scene.h * map_scale - ui.text_line_height_native(0, size)) / 2.,
                        );
                    let colors = [
                        map.color("StaticScene", 0),
                        map.color("StaticScene", 1),
                        map.color("StaticScene", 2),
                        map.color("StaticScene", 3),
                    ];
                    let paint_ui = ui.clone();
                    ui.clip_rect(
                        left,
                        top,
                        right,
                        bottom,
                        ui_action(move || {
                            paint_ui.text_at_native(
                                0, tx, ty, size, 0., 0., colors[0], colors[1], colors[2],
                                colors[3], &name,
                            )
                        }),
                    );
                }
            }
            self.paint_minimap_hint(&ui, map_scale);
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
        let mut session = Pal4Session::new();
        session
            .install_catalog(Rc::new(GameplayCatalog::load(&vfs).unwrap()))
            .unwrap();
        let game = Pal4MenuState::create(Rc::new(RefCell::new(session)));
        game.inner::<Pal4MenuState>().set_available(true);
        let hud = Pal4GameHud::create(game);
        hud.install(Some(layout));
        let inner = hud.inner::<Pal4GameHud>();
        let rect = inner.portrait().rect("BtnHelp");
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
        hud.paint_minimap_hint(&ui, 1.);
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
        assert!(calls.iter().any(|call| matches!(
            call, UiCall::TextAt { x, y, r, g, b, a, s, .. }
            if *x == 106. - width / 2. && *y == 403. - height / 2.
                && [*r, *g, *b, *a] == [251. / 255., 1., 216. / 255., 1.]
                && s == label
        )));
    }
}
