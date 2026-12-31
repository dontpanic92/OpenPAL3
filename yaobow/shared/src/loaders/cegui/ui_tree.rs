//! Adapter from CEGUI [`IUiLayoutHandle`] layouts to the shared retained
//! [`radiance::ui::UiTree`] runtime.

use crosscom::ComRc;
use radiance::ui::{
    CaptionStyle, ControlKind, SpriteFrame, SpriteSequence, StateVisuals, ThumbVisual, UiNineSlice,
    UiNode, UiRect, UiSprite, UiTree, UiVisual,
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::layout::parse_image_ref;

const DEFAULT_SEQUENCE_FRAME_DURATION: f32 = 1.0 / 8.0;

fn sprite_or_none(texture: i32, u0: f32, v0: f32, u1: f32, v1: f32) -> UiVisual {
    if texture == 0 {
        UiVisual::None
    } else {
        UiVisual::Sprite(UiSprite {
            texture_id: texture,
            uv: [u0, v0, u1, v1],
        })
    }
}

fn draw_base_visual(layout: &ComRc<IUiLayoutHandle>, i: i32) -> UiVisual {
    let frame_count = layout.draw_frame_count(i);
    if frame_count > 0 {
        let mut frames = Vec::with_capacity(frame_count as usize);
        for f in 0..frame_count {
            let tex = layout.draw_frame_texture_com_id(i, f);
            if tex != 0 {
                frames.push(SpriteFrame {
                    sprite: UiSprite {
                        texture_id: tex,
                        uv: [
                            layout.draw_frame_u0(i, f),
                            layout.draw_frame_v0(i, f),
                            layout.draw_frame_u1(i, f),
                            layout.draw_frame_v1(i, f),
                        ],
                    },
                    duration: DEFAULT_SEQUENCE_FRAME_DURATION,
                });
            }
        }
        if !frames.is_empty() {
            return UiVisual::Animated(SpriteSequence {
                frames,
                loop_count: 0,
            });
        }
    }
    sprite_or_none(
        layout.draw_texture_com_id(i),
        layout.draw_u0(i),
        layout.draw_v0(i),
        layout.draw_u1(i),
        layout.draw_v1(i),
    )
}

fn draw_state_visuals(layout: &ComRc<IUiLayoutHandle>, i: i32, normal: UiVisual) -> StateVisuals {
    StateVisuals {
        normal,
        hover: sprite_or_none(
            layout.draw_hover_texture_com_id(i),
            layout.draw_hover_u0(i),
            layout.draw_hover_v0(i),
            layout.draw_hover_u1(i),
            layout.draw_hover_v1(i),
        ),
        pressed: sprite_or_none(
            layout.draw_pressed_texture_com_id(i),
            layout.draw_pressed_u0(i),
            layout.draw_pressed_v0(i),
            layout.draw_pressed_u1(i),
            layout.draw_pressed_v1(i),
        ),
        disabled: sprite_or_none(
            layout.draw_disabled_texture_com_id(i),
            layout.draw_disabled_u0(i),
            layout.draw_disabled_v0(i),
            layout.draw_disabled_u1(i),
            layout.draw_disabled_v1(i),
        ),
        selected: sprite_or_none(
            layout.draw_selected_texture_com_id(i),
            layout.draw_selected_u0(i),
            layout.draw_selected_v0(i),
            layout.draw_selected_u1(i),
            layout.draw_selected_v1(i),
        ),
    }
}

/// Resolve a named CEGUI `(imageset, image)` pair into a [`UiVisual`].
pub fn layout_visual(layout: &ComRc<IUiLayoutHandle>, set: &str, image: &str) -> UiVisual {
    let tex = layout.image_texture(set, image);
    if tex == 0 {
        return UiVisual::None;
    }
    UiVisual::Sprite(UiSprite {
        texture_id: tex,
        uv: [
            layout.image_uv(set, image, 0),
            layout.image_uv(set, image, 1),
            layout.image_uv(set, image, 2),
            layout.image_uv(set, image, 3),
        ],
    })
}

/// Build a 9-slice [`UiVisual`] from CEGUI's 1-based clockwise-plus-center
/// imageset pieces (`{prefix}1..={prefix}9` in `imageset`), with uniform
/// logical `edge` thickness.
pub fn nine_slice_visual(
    layout: &ComRc<IUiLayoutHandle>,
    imageset: &str,
    prefix: &str,
    edge: f32,
) -> UiVisual {
    // CEGUI piece order: 1=TL, 2=T, 3=TR, 4=R, 5=BR, 6=B, 7=BL, 8=L, 9=C.
    // UiNineSlice order (row-major): TL, T, TR, L, C, R, BL, B, BR.
    const ORDER: [usize; 9] = [1, 2, 3, 8, 9, 4, 7, 6, 5];
    let mut slices = [UiSprite {
        texture_id: 0,
        uv: [0.0; 4],
    }; 9];
    let mut any = false;
    for (dst, piece) in slices.iter_mut().zip(ORDER) {
        let name = format!("{prefix}{piece}");
        let tex = layout.image_texture(imageset, &name);
        if tex != 0 {
            any = true;
            *dst = UiSprite {
                texture_id: tex,
                uv: [
                    layout.image_uv(imageset, &name, 0),
                    layout.image_uv(imageset, &name, 1),
                    layout.image_uv(imageset, &name, 2),
                    layout.image_uv(imageset, &name, 3),
                ],
            };
        }
    }
    if !any {
        return UiVisual::None;
    }
    UiVisual::nine_slice(UiNineSlice {
        slices,
        edges: [edge, edge, edge, edge],
    })
}

/// Build a PAL4 two-part confirmation/feedback modal [`UiTree`] from a dialog
/// layout (`duihuakuang0` `wentikuang` top + `wentikuangb` bottom 9-slice panels
/// prepended behind the layout's `BtYes`/`BtNo`/`BtOk` buttons).
pub fn build_pal4_dialog_tree(
    layout: &ComRc<IUiLayoutHandle>,
    width: f32,
    top_h: f32,
    bottom_h: f32,
) -> UiTree {
    let mut top = UiNode::new(
        u32::MAX - 1,
        "__panel_top",
        UiRect::new(0.0, 0.0, width, top_h),
        ControlKind::Panel,
    );
    top.visual = nine_slice_visual(layout, "duihuakuang0", "wentikuang", 17.0);

    let mut bottom = UiNode::new(
        u32::MAX - 2,
        "__panel_bottom",
        UiRect::new(0.0, top_h, width, bottom_h),
        ControlKind::Panel,
    );
    bottom.visual = nine_slice_visual(layout, "duihuakuang0", "wentikuangb", 13.0);

    let tree = build_ui_tree(layout);
    let mut roots = Vec::with_capacity(tree.roots().len() + 2);
    roots.push(top);
    roots.push(bottom);
    roots.extend(tree.roots().iter().cloned());
    UiTree::from_roots(roots)
}

/// Build a retained [`UiTree`] from a parsed CEGUI [`IUiLayoutHandle`].
///
/// The caller must keep `layout` alive for as long as the returned [`UiTree`]
/// is rendered so uploaded imageset textures remain valid in the texture cache.
pub fn build_ui_tree(layout: &ComRc<IUiLayoutHandle>) -> UiTree {
    let count = layout.draw_count();
    let mut roots = Vec::with_capacity(count.max(0) as usize);
    for i in 0..count {
        let window_id = layout.draw_window_id(i);
        let name = layout.window_name(window_id).to_owned();
        let rect = UiRect::new(
            layout.draw_x(i),
            layout.draw_y(i),
            layout.draw_w(i),
            layout.draw_h(i),
        );
        let base = draw_base_visual(layout, i);
        let interactive = layout.draw_is_interactive(i);
        let states = draw_state_visuals(layout, i, base.clone());
        let has_alt_states = !states.hover.is_empty()
            || !states.pressed.is_empty()
            || !states.disabled.is_empty()
            || !states.selected.is_empty();

        let (control, visual, state_visuals) = if interactive {
            (
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
                UiVisual::None,
                Some(states),
            )
        } else if has_alt_states {
            (ControlKind::Static, UiVisual::None, Some(states))
        } else {
            (ControlKind::Static, base, None)
        };

        let mut node = UiNode::new(window_id.max(0) as u32, name, rect, control);
        node.visual = visual;
        node.state_visuals = state_visuals;
        node.caption_style = CaptionStyle {
            color: [
                layout.window_text_color(window_id, 0),
                layout.window_text_color(window_id, 1),
                layout.window_text_color(window_id, 2),
                layout.window_text_color(window_id, 3),
            ],
            ..CaptionStyle::default()
        };
        roots.push(node);
    }
    UiTree::from_roots(roots)
}

/// Update one state sprite on a named node directly in `tree`, resolving
/// `(imageset, image)` from `layout`'s uploaded atlas without mutating the
/// layout or re-syncing the entire tree.
///
/// `state`: `0` = normal, `1` = hover, `2` = pressed, `3` = disabled, `4` = selected.
pub fn set_node_sprite(
    tree: &mut UiTree,
    layout: &ComRc<IUiLayoutHandle>,
    window_name: &str,
    state: i32,
    imageset: &str,
    image: &str,
) -> bool {
    let visual = layout_visual(layout, imageset, image);
    if visual.is_empty() {
        return false;
    }
    let Some(node) = tree.node_by_name_mut(window_name) else {
        return false;
    };
    if let Some(states) = node.state_visuals.as_mut() {
        match state {
            0 => states.normal = visual,
            1 => states.hover = visual,
            2 => states.pressed = visual,
            3 => states.disabled = visual,
            4 => states.selected = visual,
            _ => return false,
        }
    } else if state == 0 {
        node.visual = visual;
    } else {
        let mut states = StateVisuals {
            normal: std::mem::replace(&mut node.visual, UiVisual::None),
            ..StateVisuals::default()
        };
        match state {
            1 => states.hover = visual,
            2 => states.pressed = visual,
            3 => states.disabled = visual,
            4 => states.selected = visual,
            _ => return false,
        }
        node.state_visuals = Some(states);
    }
    true
}

fn property_visual(layout: &ComRc<IUiLayoutHandle>, window_id: i32, property: &str) -> UiVisual {
    let raw = layout.window_property(window_id, property);
    let Some(refr) = parse_image_ref(&raw) else {
        return UiVisual::None;
    };
    layout_visual(layout, &refr.set, &refr.image)
}

/// Attaches a retained vertical `ControlKind::ScrollBar` node to `tree`,
/// resolving its track, up/down button, and 3-slice thumb visuals from an
/// `OiramLook/MultiColumnList` window's `olxVertScrollbar*` XML properties.
#[allow(clippy::too_many_arguments)]
pub fn attach_pal4_scrollbar(
    tree: &mut UiTree,
    layout: &ComRc<IUiLayoutHandle>,
    id: u32,
    node_name: &str,
    list_window: &str,
    rect: UiRect,
    end_size: f32,
    track_cross: Option<(f32, f32)>,
    thumb_cross: Option<(f32, f32)>,
    cap_h: f32,
    step: f32,
) {
    let Some(window_id) =
        (0..layout.window_count()).find(|&i| layout.window_name(i) == list_window)
    else {
        return;
    };
    let prop = |name: &str| property_visual(layout, window_id, name);
    let up = StateVisuals {
        normal: prop("olxVertScrollbarxUpButtonNormalImage"),
        hover: prop("olxVertScrollbarxUpButtonHighlightImage"),
        pressed: prop("olxVertScrollbarxUpButtonPushedImage"),
        disabled: prop("olxVertScrollbarxUpButtonNormalImage"),
        selected: UiVisual::None,
    };
    let down = StateVisuals {
        normal: prop("olxVertScrollbarxDownButtonNormalImage"),
        hover: prop("olxVertScrollbarxDownButtonHighlightImage"),
        pressed: prop("olxVertScrollbarxDownButtonPushedImage"),
        disabled: prop("olxVertScrollbarxDownButtonNormalImage"),
        selected: UiVisual::None,
    };
    let thumb = ThumbVisual::ThreeSlice {
        normal: [
            prop("olxVertScrollbarxThumbNormalTopImage"),
            prop("olxVertScrollbarxThumbNormalMiddleImage"),
            prop("olxVertScrollbarxThumbNormalBottomImage"),
        ],
        hover: [
            prop("olxVertScrollbarxThumbHighlightTopImage"),
            prop("olxVertScrollbarxThumbHighlightMiddleImage"),
            prop("olxVertScrollbarxThumbHighlightBottomImage"),
        ],
        cap_h,
    };
    let mut node = UiNode::new(
        id,
        node_name,
        rect,
        ControlKind::ScrollBar {
            vertical: true,
            min: 0.0,
            max: 0.0,
            value: 0.0,
            step,
            page: 1.0,
            up: Some(up),
            down: Some(down),
            end_size,
            thumb,
            thumb_len: 0.0,
            click_sound: None,
            active_part: None,
            repeat_timer: 0.0,
            thumb_start: (0.0, 0.0),
            track_pad_start: 0.0,
            track_pad_end: 0.0,
            track_cross,
            thumb_cross,
        },
    );
    node.visual = prop("olxVertScrollbarBodyImage");
    tree.push_root(node);
}

/// Synchronizes a PAL4 vertical `ControlKind::ScrollBar` node's rect, range,
/// proportional thumb length, and current scroll offset before `tree.render`.
pub fn sync_pal4_scrollbar(
    tree: &mut UiTree,
    node_name: &str,
    rect: UiRect,
    page: f32,
    content: f32,
    scroll: f32,
    visible: bool,
) {
    let Some(node) = tree.find_mut(node_name) else {
        return;
    };
    node.visible = visible;
    node.rect = rect;
    if let ControlKind::ScrollBar {
        max,
        value,
        page: bar_page,
        end_size,
        thumb,
        thumb_len,
        ..
    } = &mut node.kind
    {
        let page = page.max(1.0);
        let max_scroll = (content - page).max(0.0);
        *max = max_scroll;
        *value = scroll.clamp(0.0, max_scroll);
        *bar_page = page;
        let track_h = (rect.height - *end_size * 2.0).max(0.0);
        let min_thumb = match thumb {
            ThumbVisual::ThreeSlice { cap_h, .. } => *cap_h * 2.0,
            ThumbVisual::Single(_) => 12.0,
        };
        *thumb_len = if max_scroll <= 0.0 || track_h < min_thumb {
            0.0
        } else {
            min_thumb.max(track_h.min(track_h * (page / page.max(content))))
        };
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use radiance::ui::{UiEvent, UiPointer, UiSurface};
    use radiance_scripting::comdef::services::IUiLayoutHandleImpl;

    use super::*;

    struct MockDraw {
        window_id: i32,
        name: String,
        rect: [f32; 4],
        base: i32,
        hover: i32,
        pressed: i32,
        frames: Vec<i32>,
        interactive: bool,
    }

    struct MockLayout {
        draws: RefCell<Vec<MockDraw>>,
        scratch: RefCell<String>,
    }

    ComObject_UiLayoutHandle!(super::MockLayout);

    impl IUiLayoutHandleImpl for MockLayout {
        fn native_width(&self) -> i32 {
            800
        }
        fn native_height(&self) -> i32 {
            600
        }
        fn text_dump(&self) -> &str {
            ""
        }
        fn draw_count(&self) -> i32 {
            self.draws.borrow().len() as i32
        }
        fn draw_window_id(&self, i: i32) -> i32 {
            self.draws.borrow()[i as usize].window_id
        }
        fn draw_x(&self, i: i32) -> f32 {
            self.draws.borrow()[i as usize].rect[0]
        }
        fn draw_y(&self, i: i32) -> f32 {
            self.draws.borrow()[i as usize].rect[1]
        }
        fn draw_w(&self, i: i32) -> f32 {
            self.draws.borrow()[i as usize].rect[2]
        }
        fn draw_h(&self, i: i32) -> f32 {
            self.draws.borrow()[i as usize].rect[3]
        }
        fn draw_texture_com_id(&self, i: i32) -> i32 {
            self.draws.borrow()[i as usize].base
        }
        fn draw_u0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_v0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_u1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_v1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_hover_texture_com_id(&self, i: i32) -> i32 {
            self.draws.borrow()[i as usize].hover
        }
        fn draw_hover_u0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_hover_v0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_hover_u1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_hover_v1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_pressed_texture_com_id(&self, i: i32) -> i32 {
            self.draws.borrow()[i as usize].pressed
        }
        fn draw_pressed_u0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_pressed_v0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_pressed_u1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_pressed_v1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_disabled_texture_com_id(&self, _i: i32) -> i32 {
            0
        }
        fn draw_disabled_u0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_disabled_v0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_disabled_u1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_disabled_v1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_selected_texture_com_id(&self, _i: i32) -> i32 {
            0
        }
        fn draw_selected_u0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_selected_v0(&self, _i: i32) -> f32 {
            0.0
        }
        fn draw_selected_u1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_selected_v1(&self, _i: i32) -> f32 {
            1.0
        }
        fn draw_is_interactive(&self, i: i32) -> bool {
            self.draws.borrow()[i as usize].interactive
        }
        fn draw_frame_count(&self, i: i32) -> i32 {
            self.draws.borrow()[i as usize].frames.len() as i32
        }
        fn draw_frame_texture_com_id(&self, i: i32, frame: i32) -> i32 {
            self.draws.borrow()[i as usize].frames[frame as usize]
        }
        fn draw_frame_u0(&self, _i: i32, _frame: i32) -> f32 {
            0.0
        }
        fn draw_frame_v0(&self, _i: i32, _frame: i32) -> f32 {
            0.0
        }
        fn draw_frame_u1(&self, _i: i32, _frame: i32) -> f32 {
            1.0
        }
        fn draw_frame_v1(&self, _i: i32, _frame: i32) -> f32 {
            1.0
        }
        fn draw_text(&self, _i: i32) -> &str {
            ""
        }
        fn draw_has_text(&self, _i: i32) -> bool {
            false
        }
        fn window_count(&self) -> i32 {
            self.draws.borrow().len() as i32
        }
        fn window_name(&self, i: i32) -> &str {
            let name = self
                .draws
                .borrow()
                .iter()
                .find(|d| d.window_id == i)
                .map(|d| d.name.clone())
                .unwrap_or_default();
            *self.scratch.borrow_mut() = name;
            unsafe { (*self.scratch.as_ptr()).as_str() }
        }
        fn window_type(&self, _i: i32) -> &str {
            ""
        }
        fn window_parent(&self, _i: i32) -> i32 {
            -1
        }
        fn window_property(&self, _i: i32, _name: &str) -> &str {
            ""
        }
        fn window_text_color(&self, _i: i32, c: i32) -> f32 {
            if c == 3 { 1.0 } else { 0.5 }
        }
        fn window_rect(&self, i: i32, c: i32) -> f32 {
            self.draws
                .borrow()
                .iter()
                .find(|d| d.window_id == i)
                .map(|d| d.rect[c as usize])
                .unwrap_or(0.0)
        }
        fn set_animation_time(&self, _seconds: f32) {}
        fn set_window_image(&self, i: i32, state: i32, _imageset: &str, _image: &str) -> bool {
            if let Some(d) = self
                .draws
                .borrow_mut()
                .iter_mut()
                .find(|d| d.window_id == i)
            {
                if state == 1 {
                    d.hover = -99;
                }
                return true;
            }
            false
        }
        fn image_texture(&self, set: &str, image: &str) -> i32 {
            if set == "ui" && image == "hover_alt" {
                -99
            } else {
                0
            }
        }
        fn image_uv(&self, _set: &str, _image: &str, _c: i32) -> f32 {
            0.0
        }
        fn bitmap_font_texture(&self, _font: &str) -> i32 {
            0
        }
        fn bitmap_font_glyph(&self, _font: &str, _cp: i32, _c: i32) -> f32 {
            0.0
        }
    }

    struct RecordingSurface {
        drawn: RefCell<Vec<i32>>,
        elapsed: f32,
    }

    impl UiSurface for RecordingSurface {
        fn dpi_scale(&self) -> f32 {
            1.0
        }
        fn delta_time(&self) -> f32 {
            0.016
        }
        fn elapsed_time(&self) -> f32 {
            self.elapsed
        }
        fn draw_sprite(&self, sprite: UiSprite, _rect: UiRect) {
            self.drawn.borrow_mut().push(sprite.texture_id);
        }
        fn draw_symbol(&self, _id: u32, _rect: UiRect) {}
        fn draw_texture(&self, texture_id: i32, _rect: UiRect) {
            self.drawn.borrow_mut().push(texture_id);
        }
        fn clip_rect(&self, _rect: UiRect, body: &mut dyn FnMut()) {
            body();
        }
        fn text_width(&self, _size: f32, _text: &str) -> f32 {
            0.0
        }
        fn text_height(&self, _size: f32, _wrap_width: f32, _text: &str) -> f32 {
            0.0
        }
        fn draw_text(
            &self,
            _x: f32,
            _y: f32,
            _size: f32,
            _wrap_width: f32,
            _color: [f32; 4],
            _text: &str,
        ) {
        }
    }

    #[test]
    fn builds_interactive_button_and_sequence_and_syncs_visuals() {
        let layout: ComRc<IUiLayoutHandle> = ComRc::from_object(MockLayout {
            draws: RefCell::new(vec![
                MockDraw {
                    window_id: 1,
                    name: "BtnNewGame".into(),
                    rect: [10.0, 20.0, 100.0, 40.0],
                    base: -1,
                    hover: -2,
                    pressed: -3,
                    frames: vec![],
                    interactive: true,
                },
                MockDraw {
                    window_id: 2,
                    name: "Fairy".into(),
                    rect: [200.0, 20.0, 32.0, 32.0],
                    base: 0,
                    hover: 0,
                    pressed: 0,
                    frames: vec![-10, -11, -12],
                    interactive: false,
                },
            ]),
            scratch: RefCell::new(String::new()),
        });

        let mut tree = build_ui_tree(&layout);
        let surface = RecordingSurface {
            drawn: RefCell::new(Vec::new()),
            elapsed: 0.125, // frame 1 at 8 fps
        };

        // Press inside BtnNewGame
        let events = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer::new([50.0, 30.0], true, true),
        );
        assert!(events.is_empty());
        assert_eq!(*surface.drawn.borrow(), vec![-3, -11]);

        // Release inside BtnNewGame -> Clicked event
        surface.drawn.borrow_mut().clear();
        let events = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer::new([50.0, 30.0], false, false),
        );
        assert!(events.iter().any(|e| matches!(
            e,
            UiEvent::Clicked { id: 1, name } if name == "BtnNewGame"
        )));
        assert_eq!(*surface.drawn.borrow(), vec![-2, -11]);

        // Mutate visibility + update hover image directly via set_node_sprite.
        tree.find_mut("Fairy").unwrap().visible = false;
        assert!(set_node_sprite(
            &mut tree,
            &layout,
            "BtnNewGame",
            1,
            "ui",
            "hover_alt"
        ));
        assert!(!tree.find("Fairy").unwrap().visible);

        surface.drawn.borrow_mut().clear();
        tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer::new([50.0, 30.0], false, false),
        );
        assert_eq!(*surface.drawn.borrow(), vec![-99]);
    }
}
