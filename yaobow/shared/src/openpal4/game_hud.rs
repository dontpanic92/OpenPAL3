use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPointer, UiTree},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4GameHud, IPal4GameHudImpl, IPal4MenuState},
    native_ui::{NativeLayout, Rect, Sprite},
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
    held: i32,
}
impl Default for State {
    fn default() -> Self {
        Self {
            role: -1,
            hp: -1,
            rage: -1,
            map_role: -1,
            locomotion: -1,
            held: -1,
        }
    }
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

    fn draw(
        ui: &ComRc<IUiHost>,
        tree: &mut Option<UiTree>,
        portrait: bool,
        hidden_nodes: &[u32],
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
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
                ]
                .contains(&node.name.as_str())
            } else {
                !hidden_nodes.contains(&node.id)
                    && !["SceneTimer", "StaticTimer", "ImgMinimap"].contains(&node.name.as_str())
            };
        }
        let pointer = UiPointer {
            x: ox + x * scale,
            y: oy + y * scale,
            down,
            clicked: press,
            released: release,
            ..UiPointer::default()
        };
        tree.render(ui, [ox, oy], scale, pointer)
    }

    fn hit(
        state: &mut State,
        key: i32,
        rect: Rect,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        if press && rect.contains(x, y) {
            state.held = key;
        }
        release && rect.contains(x, y) && state.held == key
    }

    /// Bottom-left Y offset of `minimap.xml` on the 800×600 HUD canvas
    /// (`pal4_dump.exe` `0x00478590..0x004785f4`: `(0, screen_h - root_h)`).
    fn minimap_offset_y(root_h: f32) -> f32 {
        let h = if root_h > 0. { root_h } else { 203. };
        (600. - h).max(0.)
    }

    fn map(&self, ui: &ComRc<IUiHost>, art: &NativeLayout, ox: f32, oy: f32, scale: f32) {
        let r = art.rect("ImgMinimap");
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        if let Some(image) = self.game.minimap_texture() {
            let d = [
                self.game.minimap_viewport(0),
                self.game.minimap_viewport(1),
                self.game.minimap_viewport(2),
                self.game.minimap_viewport(3),
            ];
            let u = [
                self.game.minimap_viewport(4),
                self.game.minimap_viewport(5),
                self.game.minimap_viewport(6),
                self.game.minimap_viewport(7),
            ];
            if d[2] > d[0] && d[3] > d[1] {
                ui.image_rect(
                    image.com_id(),
                    ox + (r.x + d[0] * r.w) * scale,
                    oy + (r.y + d[1] * r.h) * scale,
                    ox + (r.x + d[2] * r.w) * scale,
                    oy + (r.y + d[3] * r.h) * scale,
                    u[0],
                    u[1],
                    u[2],
                    u[3],
                );
            }
            for reveal in [FieldReveal::Ore, FieldReveal::Treasure] {
                let Some((sprite, rects)) = self
                    .game
                    .inner::<super::menu_state::Pal4MenuState>()
                    .field_reveal_minimap_icons(reveal)
                else {
                    continue;
                };
                let left = ox + r.x * scale;
                let top = oy + r.y * scale;
                let width = r.w * scale;
                let height = r.h * scale;
                let paint_ui = ui.clone();
                ui.clip_rect(
                    left,
                    top,
                    left + width,
                    top + height,
                    ui_action(move || {
                        for &[l, t, r, b] in &rects {
                            paint_ui.image_rect(
                                sprite.com_id(),
                                left + l * width,
                                top + t * height,
                                left + r * width,
                                top + b * height,
                                0.,
                                0.,
                                1.,
                                1.,
                            );
                        }
                    }),
                );
            }
            if self.game.minimap_viewport(8) > 0.5 {
                if let Some(arrow) = self.game.minimap_actor_icon() {
                    let cx = r.x + r.w * 0.5;
                    let cy = r.y + r.h * 0.5;
                    ui.image_rect(
                        arrow.com_id(),
                        ox + (cx - 8.) * scale,
                        oy + (cy - 8.) * scale,
                        ox + (cx + 8.) * scale,
                        oy + (cy + 8.) * scale,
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
        *self.portrait_tree.borrow_mut() = portrait.as_ref().map(build_ui_tree);
        let art = NativeLayout(portrait.clone());
        let font = art.property("StaticTimer", "Font");
        let digits = art.bitmap_font(&font);
        if !font.is_empty() && digits.is_empty() {
            log::warn!("PAL4 UI timer: cannot load portrait bitmap font '{font}'");
        }
        *self.timer_digits.borrow_mut() = digits;
        *self.portrait.borrow_mut() = portrait;
        self.bind_field_actions();
        self.state.borrow_mut().locomotion = -1;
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
            return 0;
        }
        let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
        if scale <= 0. {
            return 0;
        }
        let x = (mouse_x - fitted.x) / scale;
        let y = (mouse_y - fitted.y) / scale;
        let mut state = self.state.borrow_mut();
        let portrait = self.portrait();
        self.prepare_portrait(&mut state);
        let mut event = 0;
        for ev in Self::draw(
            &ui,
            &mut self.portrait_tree.borrow_mut(),
            true,
            &[],
            fitted.x,
            fitted.y,
            scale,
            x,
            y,
            down,
            press,
            release,
        ) {
            if let UiEvent::Clicked { name, .. } = ev {
                if name == "BtnRun" {
                    self.game.cycle_field_locomotion();
                } else if name == "BtnSystem" {
                    event = 1;
                }
            }
        }
        self.draw_timer(&ui, &portrait, fitted, scale);
        if Self::hit(
            &mut state,
            2003,
            portrait.rect("BtnHelp"),
            x,
            y,
            press,
            release,
        ) {
            event = 2;
        }
        let map = self.minimap();
        if map.0.is_some() {
            // Retail (`pal4_dump.exe` `0x00478590..0x004785f4`) anchors
            // `minimap.xml` (Root 265×203) to the bottom-left corner:
            // `(0, screen_h - minimap_h)`.
            let map_offset_y = Self::minimap_offset_y(map.rect("Root").h);
            let map_oy = fitted.y + map_offset_y * scale;
            let map_y = y - map_offset_y;
            if minimap_visible {
                self.map(&ui, &map, fitted.x, map_oy, scale);
            }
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
                fitted.x,
                map_oy,
                scale,
                x,
                map_y,
                down,
                press,
                release,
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
                    let size = 12. * scale;
                    let left = fitted.x + scene.x * scale;
                    let top = map_oy + scene.y * scale;
                    let right = left + scene.w * scale;
                    let bottom = top + scene.h * scale;
                    let tx = ui.pixel_aligned_native(
                        (left + right - ui.text_width_native(0, size, &name)) / 2.,
                    );
                    let ty = top
                        + ui.pixel_aligned_native(
                            (scene.h * scale - ui.text_line_height_native(0, size)) / 2.,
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
        }
        if !down {
            state.held = -1;
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_game_hud_press_latch_requires_release_inside() {
        let mut state = State::default();
        let rect = Rect {
            x: 10.,
            y: 20.,
            w: 30.,
            h: 40.,
        };
        assert!(!Pal4GameHud::hit(
            &mut state, 2000, rect, 15., 25., true, false
        ));
        assert_eq!(state.held, 2000);
        assert!(!Pal4GameHud::hit(
            &mut state, 2000, rect, 50., 25., false, true
        ));
        assert!(Pal4GameHud::hit(
            &mut state, 2000, rect, 15., 25., false, true
        ));
    }

    #[test]
    fn minimap_anchors_to_bottom_left_of_800x600_canvas() {
        assert_eq!(Pal4GameHud::minimap_offset_y(203.), 397.);
        assert_eq!(Pal4GameHud::minimap_offset_y(0.), 397.);
        assert_eq!(Pal4GameHud::minimap_offset_y(700.), 0.);
    }
}
