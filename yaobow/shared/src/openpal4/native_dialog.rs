use std::{cell::RefCell, collections::HashMap, rc::Rc};

use anyhow::Context;
use common::store_ext::StoreExt2;
use radiance::{
    input::{InputEngine, Key},
    radiance::UiManager,
    ui::{
        ControlKind, ImmediateUi, ImmediateWindowOptions, SpriteFrame, SpriteSequence,
        StateVisuals, UiDrawLayer, UiEvent, UiFont, UiNineSlice, UiNode, UiPointer, UiRect,
        UiSprite, UiSurface, UiTree, UiTreeFrame, UiVisual,
    },
};

use crate::{
    loaders::cegui::{
        layout::{self, ImageRef},
        sequence::SequenceAnimation,
        ui_layout_handle::uv_for,
    },
    ui::{
        dialog_box::{AvatarPosition, DialogBox, DialogBoxPresenter},
        dialog_markup::{self, Segment},
    },
};

use super::{
    asset_loader::{AssetLoader, ImageSetImage},
    native_ui::{Rect as NativeRect, hit_button},
};

type Rect = [f32; 4];

#[derive(Clone, Copy)]
struct AtlasEntry {
    sprite: UiSprite,
    width: f32,
    height: f32,
}

#[derive(Default)]
struct TextReveal {
    elapsed: f32,
    visible: usize,
}

impl TextReveal {
    fn update(&mut self, delta_sec: f32, glyphs: usize) {
        if delta_sec.is_finite() && delta_sec > 0. {
            self.elapsed += delta_sec;
            // OLSDialogEditbox advances once, then clears its timer (not a catch-up loop).
            if self.elapsed > 0.1 {
                self.visible = (self.visible + 1).min(glyphs);
                self.elapsed = 0.;
            }
        }
    }

    fn advance(&mut self, glyphs: usize) -> bool {
        if self.visible < glyphs {
            self.visible = glyphs;
            false
        } else {
            *self = Self::default();
            true
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DialogKind {
    Talk,
    Message,
    Selection,
    Confirmation,
    Quest,
    Inn { show_delegate: bool },
    Tutorial,
}

impl DialogKind {
    fn text_widget(self) -> &'static str {
        match self {
            Self::Talk => "ScenarioDialog/EditDialog",
            Self::Selection | Self::Inn { .. } => "SelectDialog/EditQuestion",
            Self::Tutorial => "TutorialWindow/EditInfo",
            _ => "CommonDialog/Message",
        }
    }

    fn selection_layout(self) -> bool {
        matches!(self, Self::Selection | Self::Inn { .. })
    }
}

struct Widget {
    rect: Rect,
    visuals: StateVisuals,
    text_color: [f32; 4],
}

pub(crate) struct DialogArtwork {
    sprites: Vec<Rc<radiance::rendering::Sprite>>,
    widgets: HashMap<String, Widget>,
    common_line_spacing: f32,
    click_visual: UiVisual,
    world_map_tree: RefCell<UiTree>,
}

fn build_widget_visual(
    images: &HashMap<String, AtlasEntry>,
    reference: Option<&ImageRef>,
    frame: &[Option<ImageRef>; 8],
) -> UiVisual {
    let lookup = |r: &ImageRef| images.get(&format!("{}:{}", r.set, r.image).to_lowercase());
    let Some(center) = reference.and_then(lookup) else {
        return UiVisual::None;
    };
    if frame.iter().all(Option::is_some) {
        let corners: Vec<&AtlasEntry> = frame
            .iter()
            .filter_map(|r| r.as_ref().and_then(lookup))
            .collect();
        if corners.len() == 8 {
            return UiVisual::nine_slice(UiNineSlice {
                slices: [
                    corners[0].sprite,
                    corners[1].sprite,
                    corners[2].sprite,
                    corners[3].sprite,
                    center.sprite,
                    corners[4].sprite,
                    corners[5].sprite,
                    corners[6].sprite,
                    corners[7].sprite,
                ],
                edges: [
                    corners[0].width,
                    corners[0].height,
                    corners[2].width,
                    corners[5].height,
                ],
            });
        }
    }
    UiVisual::Sprite(center.sprite)
}

impl DialogArtwork {
    pub(super) fn has_reward_hint(&self) -> bool {
        self.widgets.contains_key("hintWindow/ImgFrame")
            && self.widgets.contains_key("hintWindow/EditMessage")
    }

    pub(crate) fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        struct RawWidget {
            rect: Rect,
            images: [Option<ImageRef>; 3],
            frame: [Option<ImageRef>; 8],
            text_color: [f32; 4],
        }
        let mut raw_widgets = HashMap::new();
        let mut click_sequence = None;
        let mut common_line_spacing = 0.;
        for file in [
            "ScenarioDialog",
            "CommonDialog",
            "SelectDialog",
            "hintWindow",
            "TutorialWindow",
            "WorldMap",
        ] {
            let parsed =
                layout::load_layout(loader.vfs(), &format!("/gamedata/ui/layouts/{file}.xml"))
                    .with_context(|| format!("loading {file}.xml"))?;
            let mut rects: Vec<Rect> = Vec::new();
            for window in &parsed.windows {
                if file == "CommonDialog" && window.name == "Message" {
                    if let Some(property) = window
                        .properties
                        .iter()
                        .find(|p| p.name == "LineSpaceExtent")
                    {
                        common_line_spacing = property
                            .value
                            .parse()
                            .context("reading CommonDialog Message LineSpaceExtent")?;
                    }
                }
                if file == "ScenarioDialog" && window.name == "ImgClick" {
                    if let Some(name) = &window.seg_image {
                        let path = format!("/gamedata/ui/sequence_images/{name}.seqimage");
                        click_sequence = Some(
                            SequenceAnimation::parse(&loader.vfs().read_to_end(&path)?)
                                .with_context(|| format!("loading {path}"))?,
                        );
                    }
                }
                let parent = window
                    .parent
                    .map_or([0., 0., 800., 600.], |id| rects[id as usize]);
                let (x, y, w, h) = window.area.resolve(parent[2], parent[3]);
                let rect = [parent[0] + x, parent[1] + y, w, h];
                rects.push(rect);
                let frame = [
                    "TopLeftFrameImage",
                    "TopFrameImage",
                    "TopRightFrameImage",
                    "LeftFrameImage",
                    "RightFrameImage",
                    "BottomLeftFrameImage",
                    "BottomFrameImage",
                    "BottomRightFrameImage",
                ]
                .map(|name| {
                    window
                        .properties
                        .iter()
                        .find(|p| p.name == name)
                        .and_then(|p| layout::parse_image_ref(&p.value))
                });
                let text_color = window
                    .properties
                    .iter()
                    .find(|p| p.name == "NormalTextColour")
                    .and_then(|p| u32::from_str_radix(&p.value, 16).ok())
                    .map(|argb| {
                        [
                            ((argb >> 16) & 255) as f32 / 255.,
                            ((argb >> 8) & 255) as f32 / 255.,
                            (argb & 255) as f32 / 255.,
                            (argb >> 24) as f32 / 255.,
                        ]
                    })
                    .unwrap_or([1.; 4]);
                raw_widgets.insert(
                    format!("{file}/{}", window.name),
                    RawWidget {
                        rect,
                        images: [
                            window
                                .image
                                .clone()
                                .or_else(|| window.overlay_normal_image.clone()),
                            window.overlay_highlight_image.clone(),
                            window.overlay_pushed_image.clone(),
                        ],
                        frame,
                        text_color,
                    },
                );
            }
        }
        let mut sprites = Vec::new();
        let mut images = HashMap::new();
        let mut index = crate::loaders::cegui::ui_layout_handle::ImagesetIndex::new(
            "/gamedata/ui/imagesets".into(),
        );
        for set in [
            "zhujiemian0",
            "duihuakuang0",
            "kuang20",
            "gy0",
            "kuang0",
            "biaoti0",
            "maimai0",
            "8000",
        ] {
            let (atlas, png) = index.load(loader.vfs(), set)?;
            let sprite = Rc::new(radiance::rendering::Sprite::load_from_image(
                image::load_from_memory(&png)?.to_rgba8(),
                loader.component_factory().as_ref(),
            ));
            let texture_id = (sprites.len() + 1) as i32;
            let tex_size = [sprite.width(), sprite.height()];
            sprites.push(sprite);
            for (name, rect) in atlas.images {
                let [uv0, uv1] =
                    image_uvs([rect.x, rect.y, rect.width, rect.height], tex_size, false);
                images.insert(
                    format!("{set}:{name}").to_lowercase(),
                    AtlasEntry {
                        sprite: UiSprite {
                            texture_id,
                            uv: [uv0[0], uv0[1], uv1[0], uv1[1]],
                        },
                        width: rect.width as f32,
                        height: rect.height as f32,
                    },
                );
            }
        }
        let widgets: HashMap<String, Widget> = raw_widgets
            .into_iter()
            .map(|(key, raw)| {
                let normal = build_widget_visual(&images, raw.images[0].as_ref(), &raw.frame);
                let hover = build_widget_visual(&images, raw.images[1].as_ref(), &raw.frame);
                let pressed = build_widget_visual(&images, raw.images[2].as_ref(), &raw.frame);
                (
                    key,
                    Widget {
                        rect: raw.rect,
                        visuals: StateVisuals {
                            normal,
                            hover,
                            pressed,
                            disabled: UiVisual::None,
                            selected: UiVisual::None,
                        },
                        text_color: raw.text_color,
                    },
                )
            })
            .collect();

        let click_visual = click_sequence
            .and_then(|seq| {
                let frames: Vec<SpriteFrame> = seq
                    .frames
                    .iter()
                    .filter_map(|(r, dur)| {
                        images
                            .get(&format!("{}:{}", r.set, r.image).to_lowercase())
                            .map(|entry| SpriteFrame {
                                sprite: entry.sprite,
                                duration: *dur,
                            })
                    })
                    .collect();
                (!frames.is_empty()).then_some(UiVisual::Animated(SpriteSequence {
                    frames,
                    loop_count: seq.loops,
                }))
            })
            .unwrap_or_else(|| {
                widgets
                    .get("ScenarioDialog/ImgClick")
                    .map_or(UiVisual::None, |w| w.visuals.normal.clone())
            });

        let mut world_map_roots = Vec::new();
        let mut next_id = 1u32;
        if let Some(bg) = widgets.get("WorldMap/ditu") {
            let mut node = UiNode::new(
                next_id,
                "ditu",
                UiRect::new(bg.rect[0], bg.rect[1], bg.rect[2], bg.rect[3]),
                ControlKind::Static,
            );
            node.visual = bg.visuals.normal.clone();
            world_map_roots.push(node);
            next_id += 1;
        }
        for &(btn, _) in &WORLD_MAP_BUTTONS {
            let key = format!("WorldMap/{btn}");
            if let Some(w) = widgets.get(&key) {
                let mut node = UiNode::new(
                    next_id,
                    btn,
                    UiRect::new(w.rect[0], w.rect[1], w.rect[2], w.rect[3]),
                    ControlKind::Button {
                        selected: false,
                        hover_sound: None,
                        click_sound: None,
                    },
                );
                node.visual = w.visuals.normal.clone();
                node.state_visuals = Some(w.visuals.clone());
                world_map_roots.push(node);
                next_id += 1;
            }
        }
        let world_map_tree = RefCell::new(UiTree::from_roots(world_map_roots));

        Ok(Self {
            sprites,
            widgets,
            common_line_spacing,
            click_visual,
            world_map_tree,
        })
    }

    fn rect(&self, name: &str) -> Rect {
        self.widgets.get(name).map_or([0.; 4], |w| w.rect)
    }

    fn visual(&self, name: &str, state: usize) -> Option<&UiVisual> {
        let widget = self.widgets.get(name)?;
        Some(match state {
            2 => widget.visuals.pick(true, true, true, false),
            1 => widget.visuals.pick(true, false, true, false),
            _ => widget.visuals.pick(true, false, false, false),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Canvas {
    x: f32,
    y: f32,
    scale: f32,
}

impl Canvas {
    pub(super) fn new([width, height]: [f32; 2]) -> Self {
        let scale = (width / 800.).min(height / 600.).max(f32::EPSILON);
        Self {
            x: (width - 800. * scale) / 2.,
            y: (height - 600. * scale) / 2.,
            scale,
        }
    }
    pub(super) fn point(self, x: f32, y: f32) -> [f32; 2] {
        [self.x + x * self.scale, self.y + y * self.scale]
    }

    pub(super) fn scale(self) -> f32 {
        self.scale
    }
}

pub(super) fn image_uvs(rect: [u32; 4], [width, height]: [u32; 2], mirror: bool) -> [[f32; 2]; 2] {
    let (u0, v0, u1, v1) = uv_for(rect, width, height);
    let (u0, u1) = if mirror { (u1, u0) } else { (u0, u1) };
    [[u0, v0], [u1, v1]]
}

fn portrait_visual(image: &ImageSetImage, mirror: bool, id: i32) -> UiVisual {
    let [uv0, uv1] = image_uvs(
        [image.x, image.y, image.width, image.height],
        [image.sprite.width(), image.sprite.height()],
        mirror,
    );
    UiVisual::Sprite(UiSprite {
        texture_id: id,
        uv: [uv0[0], uv0[1], uv1[0], uv1[1]],
    })
}

#[derive(Debug)]
struct Glyph {
    ch: char,
    x: f32,
    y: f32,
    color: [f32; 4],
}

fn paginate(
    segments: &[Segment],
    width: f32,
    height: f32,
    size: f32,
    spacing: f32,
    mut measure: impl FnMut(char) -> f32,
) -> Vec<Vec<Glyph>> {
    let mut pages = vec![Vec::new()];
    let (mut x, mut y) = (0., 0.);
    for segment in segments {
        for ch in segment.text.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                x = 0.;
                y += size + spacing;
                continue;
            }
            let advance = measure(ch);
            if x > 0. && x + advance > width {
                x = 0.;
                y += size + spacing;
            }
            if y + size > height {
                if !pages.last().unwrap().is_empty() {
                    pages.push(Vec::new());
                }
                x = 0.;
                y = 0.;
            }
            pages.last_mut().unwrap().push(Glyph {
                ch,
                x,
                y,
                color: segment.color,
            });
            x += advance;
        }
    }
    pages
}

const PAGE_PORTRAIT: u32 = 100;
const PAGE_CONTINUE: u32 = 101;
const PAGE_TEXT: u32 = 102;

fn page_node(id: u32, name: &str, [x, y, w, h]: Rect, visual: UiVisual) -> UiNode {
    let mut node = UiNode::new(id, name, UiRect::new(x, y, w, h), ControlKind::Static);
    node.visual = visual;
    node.custom_paint = id == PAGE_TEXT;
    node
}

fn paint_page(
    tree: &UiTree,
    surface: &dyn UiSurface,
    origin: [f32; 2],
    scale: f32,
    size: f32,
    glyphs: &[Glyph],
) {
    let frame = tree.artwork_frame(origin, scale, None, None);
    tree.paint_frame_scoped(surface, &frame, &|scope, _| {
        for glyph in glyphs {
            let mut bytes = [0; 4];
            scope.text(
                UiFont::Current,
                [glyph.x, glyph.y],
                Some(size),
                glyph.color,
                glyph.ch.encode_utf8(&mut bytes),
            );
        }
    });
}

struct DialogPage {
    tree: UiTree,
    portrait_sprites: Vec<Rc<radiance::rendering::Sprite>>,
}

impl DialogPage {
    fn new(kind: DialogKind, art: &DialogArtwork, rows: usize) -> Self {
        let mut nodes = Vec::new();
        let mut add = |name, rect| {
            let visual = art.visual(name, 0).cloned().unwrap_or(UiVisual::None);
            nodes.push(page_node(nodes.len() as u32, name, rect, visual));
        };
        match kind {
            DialogKind::Talk => {
                let name = "ScenarioDialog/ScenarioDialog";
                add(name, art.rect(name));
                nodes.push(page_node(
                    PAGE_PORTRAIT,
                    "Portrait",
                    [0.; 4],
                    UiVisual::None,
                ));
                nodes.push(page_node(
                    PAGE_CONTINUE,
                    "Continue",
                    art.rect("ScenarioDialog/ImgClick"),
                    art.click_visual.clone(),
                ));
            }
            DialogKind::Selection | DialogKind::Inn { .. } => {
                let head = "SelectDialog/Panelhead";
                let body = "SelectDialog/Panelbody";
                let foot = "SelectDialog/Panelfoot";
                add(head, art.rect(head));
                for row in 0..rows {
                    add(body, translate_rect(art.rect(body), [0., row as f32 * 24.]));
                }
                add(
                    foot,
                    translate_rect(art.rect(foot), [0., (rows - 1) as f32 * 24.]),
                );
            }
            DialogKind::Tutorial => {
                for name in [
                    "TutorialWindow/di",
                    "TutorialWindow/kuangshang",
                    "TutorialWindow/kuangzhong",
                    "TutorialWindow/kuangxia",
                ] {
                    add(name, art.rect(name));
                }
            }
            _ => {
                for name in ["CommonDialog/FrameMessage", "CommonDialog/FrameButton"] {
                    add(name, art.rect(name));
                }
            }
        }
        let name = kind.text_widget();
        nodes.push(page_node(PAGE_TEXT, name, art.rect(name), UiVisual::None));
        if kind != DialogKind::Talk {
            nodes.push(page_node(
                PAGE_CONTINUE,
                "Continue",
                [0.; 4],
                art.click_visual.clone(),
            ));
        }
        Self {
            tree: UiTree::from_roots(nodes),
            portrait_sprites: Vec::new(),
        }
    }

    fn set_text(&mut self, [x, y, w, h]: Rect) {
        self.tree.node_mut(PAGE_TEXT).unwrap().rect = UiRect::new(x, y, w, h);
    }

    fn set_common_geometry(&mut self, height: f32, button_y: f32) {
        self.tree
            .node_by_name_mut("CommonDialog/FrameMessage")
            .unwrap()
            .rect
            .height = height;
        self.tree
            .node_by_name_mut("CommonDialog/FrameButton")
            .unwrap()
            .rect
            .y = button_y;
    }

    fn set_continue(&mut self, show: bool, [x, y, w, h]: Rect) {
        let node = self.tree.node_mut(PAGE_CONTINUE).unwrap();
        node.visible = show;
        if show {
            node.rect = UiRect::new(x, y, w, h);
        }
    }

    fn set_portrait(
        &mut self,
        art: &DialogArtwork,
        portrait: Option<(&ImageSetImage, Rect, bool)>,
    ) {
        let node = self.tree.node_mut(PAGE_PORTRAIT).unwrap();
        node.visible = portrait.is_some();
        if let Some((image, [x, y, w, h], mirror)) = portrait {
            if self.portrait_sprites.is_empty() {
                self.portrait_sprites.clone_from(&art.sprites);
                self.portrait_sprites.push(Rc::clone(&image.sprite));
            } else {
                *self.portrait_sprites.last_mut().unwrap() = Rc::clone(&image.sprite);
            }
            node.rect = UiRect::new(x, y, w, h);
            node.visual = portrait_visual(image, mirror, self.portrait_sprites.len() as i32);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        manager: &UiManager,
        art: &DialogArtwork,
        canvas: Canvas,
        offset: [f32; 2],
        elapsed: f64,
        size: f32,
        glyphs: &[Glyph],
    ) {
        let sprites = if self.portrait_sprites.is_empty() {
            &art.sprites
        } else {
            &self.portrait_sprites
        };
        manager.with_sprite_table_surface(
            UiDrawLayer::Foreground,
            elapsed as f32,
            sprites,
            |surface| {
                paint_page(
                    &self.tree,
                    surface,
                    canvas.point(offset[0], offset[1]),
                    canvas.scale,
                    size,
                    glyphs,
                );
            },
        );
    }
}

pub(crate) fn draw_hint_notice(
    manager: &UiManager,
    loader: &AssetLoader,
    text: &str,
    center: [f32; 2],
) {
    let Some(art) = loader.dialog_artwork() else {
        return;
    };
    let canvas = Canvas::new(manager.frame_input().viewport.size);
    let default = art
        .widgets
        .get("hintWindow/EditMessage")
        .map_or([251. / 255., 1., 216. / 255., 1.], |widget| {
            widget.text_color
        });
    let segments = dialog_markup::parse(text, default);
    let plain: String = segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect();
    let plain = plain.trim_end_matches(['\r', '\n']);
    let size = 13.;
    let draw_size = manager.native_game_font_size().unwrap_or(size);
    manager.with_native_game_font(0, || {
        let measure = |ch| manager.measure_char_advance(ch, draw_size);
        let width = plain
            .lines()
            .map(|line| line.chars().map(measure).sum::<f32>())
            .fold(0., f32::max)
            .min(720.);
        let glyphs = paginate(&segments, width.max(1.), f32::MAX, size, 0., measure);
        let height = glyphs[0]
            .iter()
            .map(|glyph| glyph.y + size)
            .fold(size, f32::max);
        let rect = [
            center[0] * 800. - (width + 39.) / 2.,
            center[1] * 600. - (height + 29.) / 2.,
            width + 39.,
            height + 29.,
        ];
        let frame = "hintWindow/ImgFrame";
        let tree = UiTree::from_roots(vec![
            page_node(
                0,
                frame,
                rect,
                art.visual(frame, 0).cloned().unwrap_or(UiVisual::None),
            ),
            page_node(
                PAGE_TEXT,
                "Hint text",
                [rect[0] + 21., rect[1] + 15., width, height],
                UiVisual::None,
            ),
        ]);
        manager.with_sprite_table_surface(UiDrawLayer::Foreground, 0., &art.sprites, |surface| {
            paint_page(
                &tree,
                surface,
                [canvas.x, canvas.y],
                canvas.scale,
                draw_size,
                &glyphs[0],
            );
        });
    });
}

/// Native `WorldMapWindow` constructor (`0x00483700..0x00483ceb`) mapping
/// `WorldMap.xml` `Btn1..Btn21` to their `worldMap.csb` scene/callback IDs.
pub(crate) const WORLD_MAP_BUTTONS: [(&str, &str); 21] = [
    ("Btn1", "M05"),
    ("Btn2", "Q05"),
    ("Btn3", "M15"),
    ("Btn4", "M03"),
    ("Btn5", "Q13"),
    ("Btn6", "M17"),
    ("Btn7", "M13"),
    ("Btn8", "Q09"),
    ("Btn9", "Q08"),
    ("Btn10", "Q01"),
    ("Btn11", "Q06"),
    ("Btn12", "M14"),
    ("Btn13", "Q03"),
    ("Btn14", "Q02"),
    ("Btn15", "M09"),
    ("Btn16", "Q07"),
    ("Btn17", "M11"),
    ("Btn18", "M02"),
    ("Btn19", "Q04"),
    ("Btn20", "M19"),
    ("Btn21", "Q10"),
];

pub(crate) fn draw_world_map(
    manager: &UiManager,
    loader: &AssetLoader,
    session: &super::session::Pal4Session,
) {
    let Some(art) = loader.dialog_artwork() else {
        return;
    };
    let frame_input = manager.frame_input();
    let canvas = Canvas::new(frame_input.viewport.size);
    let pointer = frame_input.pointer;
    let mut tree = art.world_map_tree.borrow_mut();
    for &(btn, scene_id) in &WORLD_MAP_BUTTONS {
        if let Some(node) = tree.find_mut(btn) {
            node.visible = session.world_map_state(scene_id) != 0;
        }
    }
    let events =
        manager.with_sprite_table_surface(UiDrawLayer::Foreground, 0.0, &art.sprites, |surface| {
            tree.render(surface, [canvas.x, canvas.y], canvas.scale, pointer)
        });
    for event in events {
        if let UiEvent::Clicked { name, .. } = event {
            if let Some(&(_, scene_id)) = WORLD_MAP_BUTTONS.iter().find(|&&(b, _)| b == name) {
                session.buffer_world_map_callback(scene_id.to_string());
            }
        }
    }
}

pub(crate) struct NativeDialogPresenter {
    art: Option<Rc<DialogArtwork>>,
    kind: DialogKind,
    choices: Vec<String>,
    position: [f32; 2],
    page: usize,
    selected: usize,
    armed: bool,
    choice_controls: UiTree,
    page_art: Option<DialogPage>,
    mouse_down: bool,
    pages: Option<Vec<Vec<Glyph>>>,
    scripted_common_layout: bool,
    common_text: Option<(Vec<Glyph>, f32)>,
    reveal: TextReveal,
    animation_elapsed: f64,
    pointer_position: Option<[f32; 2]>,
}

impl NativeDialogPresenter {
    pub(crate) fn new(
        loader: &AssetLoader,
        kind: DialogKind,
        choices: Vec<String>,
        position: [f32; 2],
    ) -> Self {
        let choice_controls = build_choice_controls(choices.len());
        Self {
            art: loader.dialog_artwork(),
            kind,
            choices,
            position,
            page: 0,
            selected: 0,
            armed: false,
            choice_controls,
            page_art: None,
            mouse_down: false,
            pages: None,
            scripted_common_layout: false,
            common_text: None,
            reveal: TextReveal::default(),
            animation_elapsed: 0.,
            pointer_position: None,
        }
    }

    pub(crate) fn new_scripted(
        loader: &AssetLoader,
        kind: DialogKind,
        choices: Vec<String>,
        position: [f32; 2],
    ) -> Self {
        let mut presenter = Self::new(loader, kind, choices, position);
        presenter.scripted_common_layout =
            matches!(kind, DialogKind::Message | DialogKind::Confirmation);
        presenter
    }

    pub(crate) fn choice_count(&self) -> usize {
        self.choices.len()
    }

    pub(crate) fn text_color(&self) -> [f32; 4] {
        self.art
            .as_ref()
            .and_then(|art| art.widgets.get(self.kind.text_widget()))
            .map_or([1.; 4], |widget| widget.text_color)
    }

    pub(crate) fn prime_input(&mut self, manager: &UiManager, input: &dyn InputEngine) {
        self.choice_controls.reset_pointer();
        let pointer = manager.frame_input().pointer;
        self.pointer_position = Some([pointer.x, pointer.y]);
        self.mouse_down = pointer.down;
        self.armed = !self.mouse_down
            && ![Key::Space, Key::GamePadEast, Key::GamePadSouth]
                .iter()
                .any(|&key| input.get_key_state(key).is_down());
    }

    pub(crate) fn update(
        &mut self,
        dialog: &DialogBox,
        manager: &UiManager,
        input: &dyn InputEngine,
        delta_sec: f32,
    ) -> Option<i32> {
        let frame_input = manager.frame_input();
        if delta_sec.is_finite() && delta_sec > 0. {
            self.animation_elapsed += delta_sec as f64;
        }
        let inp = self.poll_input(frame_input.pointer.down, input);
        let Some(art) = self.art.clone() else {
            if matches!(self.kind, DialogKind::Inn { .. }) {
                let [width, height] = frame_input.viewport.size;
                let mut options = ImmediateWindowOptions::default();
                options.position = Some([width * 0.5, height * 0.5]);
                options.pivot = Some([0.5, 0.5]);
                options.auto_resize = true;
                options.collapsible = false;
                return manager
                    .with_immediate_window("客栈", options, |imm| {
                        present_inn_fallback(
                            &mut self.choice_controls,
                            &self.choices,
                            imm,
                            frame_input.pointer,
                            inp.armed,
                        )
                    })
                    .flatten();
            }
            DialogBoxPresenter::new().update(dialog, 0.);
            if inp.armed && (!inp.down && inp.release || inp.confirm) {
                return Some(self.selected as i32 + 1);
            }
            return None;
        };
        let canvas = Canvas::new(frame_input.viewport.size);
        let [x, y] = [frame_input.pointer.x, frame_input.pointer.y];
        let pointer_moved = self.pointer_position.replace([x, y]) != Some([x, y]);
        let mouse = [(x - canvas.x) / canvas.scale, (y - canvas.y) / canvas.scale];
        let rows = self.choices.len().clamp(1, 18);
        if self.scripted_common_layout {
            if let Some((draw_size, line_spacing)) = manager.native_game_font_metrics(0) {
                return manager.with_native_game_font(0, || {
                    let page_art = self
                        .page_art
                        .get_or_insert_with(|| DialogPage::new(self.kind, &art, rows));
                    let message = art.rect("CommonDialog/Message");
                    let (glyphs, height) = self.common_text.get_or_insert_with(|| {
                        let glyphs = paginate(
                            dialog.segments(),
                            message[2] - 5.,
                            f32::INFINITY,
                            line_spacing,
                            art.common_line_spacing,
                            |ch| manager.measure_char_advance(ch, draw_size),
                        )
                        .pop()
                        .unwrap();
                        let height = glyphs
                            .last()
                            .map_or(0., |glyph| glyph.y + line_spacing + art.common_line_spacing);
                        (glyphs, height)
                    });
                    let delta = *height + 8. - message[3];
                    let [_, _, width, old_height] = art.rect("CommonDialog/FrameMessage");
                    let [_, button_y, _, button_height] = art.rect("CommonDialog/FrameButton");
                    let height = old_height + delta;
                    // The native anchor is at the center of the button strip.
                    let origin = [
                        800. * self.position[0] - width / 2.,
                        600. * self.position[1] - height - button_height / 2.,
                    ];
                    let button_offset = [origin[0], origin[1] + delta];
                    page_art.set_common_geometry(height, button_y + delta);
                    page_art.set_text(message);
                    page_art.set_continue(false, [0.; 4]);
                    page_art.paint(manager, &art, canvas, origin, 0., draw_size, glyphs);
                    self.update_choice_buttons(
                        manager,
                        canvas,
                        input,
                        button_offset,
                        1,
                        mouse,
                        pointer_moved,
                        inp,
                    )
                });
            }
        }
        let offset = self.panel_offset(rows);
        manager.with_font(UiFont::GameLarge, || {
            let page_art = self
                .page_art
                .get_or_insert_with(|| DialogPage::new(self.kind, &art, rows));
            if self.scripted_common_layout {
                page_art.set_common_geometry(
                    art.rect("CommonDialog/FrameMessage")[3],
                    art.rect("CommonDialog/FrameButton")[1],
                );
            }
            let talk = self.kind == DialogKind::Talk;
            let selection = self.kind.selection_layout();
            let tutorial = self.kind == DialogKind::Tutorial;
            let mut text_rect = art.rect(self.kind.text_widget());
            let size = if talk { 20. } else { 13. };
            let spacing = if talk {
                3.
            } else if selection {
                8.
            } else if tutorial {
                6.
            } else {
                0.
            };
            let portrait = dialog.avatar().filter(|_| talk).map(|avatar| {
                let mut rect = art.rect("ScenarioDialog/ImgPortrait");
                rect[2] = rect[3] * avatar.width as f32 / avatar.height.max(1) as f32;
                let right = dialog.avatar_position() == AvatarPosition::Right;
                if right {
                    rect[0] = 800. - rect[2];
                    text_rect[2] = text_rect[2].min(rect[0] - 10. - text_rect[0]);
                } else {
                    let end = text_rect[0] + text_rect[2];
                    text_rect[0] = text_rect[0].max(rect[0] + rect[2] + 10.);
                    text_rect[2] = end - text_rect[0];
                }
                (avatar, rect, right)
            });
            if text_rect[2] < size {
                text_rect[2] = size;
            }
            let pages = self.pages.get_or_insert_with(|| {
                paginate(
                    dialog.segments(),
                    text_rect[2],
                    text_rect[3],
                    size,
                    spacing,
                    |ch| manager.measure_char_advance(ch, size),
                )
            });
            self.page = self.page.min(pages.len() - 1);
            if talk {
                self.reveal.update(delta_sec, pages[self.page].len());
            }
            let last = self.page + 1 == pages.len();
            page_art.set_text(text_rect);
            if talk {
                page_art.set_portrait(&art, portrait);
            } else {
                page_art.set_continue(
                    !last,
                    [
                        text_rect[0] + text_rect[2] - 13.,
                        text_rect[1] + text_rect[3] - 12.,
                        13.,
                        12.,
                    ],
                );
            }
            let visible = if talk {
                self.reveal.visible
            } else {
                pages[self.page].len()
            };
            page_art.paint(
                manager,
                &art,
                canvas,
                offset,
                self.animation_elapsed,
                size,
                &pages[self.page][..visible],
            );
            if !last || talk {
                if inp.confirm || inp.release {
                    if !talk || self.reveal.advance(pages[self.page].len()) {
                        if last {
                            return Some(1);
                        }
                        self.page += 1;
                    }
                }
                return None;
            }
            self.update_choice_buttons(
                manager,
                canvas,
                input,
                offset,
                rows,
                mouse,
                pointer_moved,
                inp,
            )
        })
    }

    fn poll_input(&mut self, down: bool, input: &dyn InputEngine) -> DialogInput {
        let confirms = [Key::Space, Key::GamePadEast, Key::GamePadSouth];
        let confirm_down = confirms
            .iter()
            .any(|&key| input.get_key_state(key).is_down());
        let confirm = self.armed
            && confirms
                .iter()
                .any(|&key| input.get_key_state(key).pressed());
        let press = self.armed && down && !self.mouse_down;
        let release = self.armed && !down && self.mouse_down;
        let armed = self.armed;
        if !confirm_down && !down {
            self.armed = true;
        }
        self.mouse_down = down;
        DialogInput {
            armed,
            down,
            confirm,
            press,
            release,
        }
    }

    fn panel_offset(&self, rows: usize) -> [f32; 2] {
        if matches!(self.kind, DialogKind::Talk | DialogKind::Tutorial) {
            return [0., 0.];
        }
        let (width, height) = if self.kind.selection_layout() {
            (278., 65. + rows as f32 * 24. + 24.)
        } else {
            (273., 107.)
        };
        [
            (800. * self.position[0] - width / 2.).clamp(0., 800. - width),
            (600. * self.position[1] - height / 2.).clamp(0., 600. - height),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn update_choice_buttons(
        &mut self,
        manager: &UiManager,
        canvas: Canvas,
        input: &dyn InputEngine,
        offset: [f32; 2],
        rows: usize,
        mouse: [f32; 2],
        pointer_moved: bool,
        inp: DialogInput,
    ) -> Option<i32> {
        let art = self.art.as_ref()?;
        let selection = self.kind.selection_layout();
        let tutorial = self.kind == DialogKind::Tutorial;
        let count = self.choices.len().max(1);
        let wheel = manager.frame_input().pointer.wheel;
        if inp.armed {
            if [Key::Up, Key::Left, Key::GamePadDPadUp, Key::GamePadDPadLeft]
                .iter()
                .any(|&key| input.get_key_state(key).pressed())
                || wheel > 0.
            {
                self.selected = (self.selected + count - 1) % count;
            }
            if [
                Key::Down,
                Key::Right,
                Key::GamePadDPadDown,
                Key::GamePadDPadRight,
            ]
            .iter()
            .any(|&key| input.get_key_state(key).pressed())
                || wheel < 0.
            {
                self.selected = (self.selected + 1) % count;
            }
        }
        let first = self.selected.saturating_sub(rows - 1);
        let buttons: Vec<_> = (0..count)
            .filter(|&index| !selection || (first..first + rows).contains(&index))
            .map(|index| {
                let name = if selection {
                    "SelectDialog/StaticAnswer"
                } else if tutorial {
                    "TutorialWindow/BtnOk"
                } else if matches!(self.kind, DialogKind::Confirmation | DialogKind::Quest) {
                    if index == 0 {
                        "CommonDialog/BtYes"
                    } else {
                        "CommonDialog/BtNo"
                    }
                } else {
                    "CommonDialog/BtOk"
                };
                let mut rect = art.rect(name);
                if selection {
                    rect[1] += (index - first) as f32 * 24.;
                }
                (index, name, translate_rect(rect, offset))
            })
            .collect();
        let hovered_choice = buttons
            .iter()
            .find(|(_, _, rect)| {
                mouse[0] >= rect[0]
                    && mouse[0] < rect[0] + rect[2]
                    && mouse[1] >= rect[1]
                    && mouse[1] < rect[1] + rect[3]
            })
            .map(|(index, _, _)| *index);
        if inp.armed && (pointer_moved || inp.press) {
            if let Some(index) = hovered_choice {
                self.selected = index;
            }
        }
        bind_choice_controls(&mut self.choice_controls, &buttons);
        let labels = if selection {
            buttons
                .iter()
                .map(|&(index, _, _)| dialog_markup::strip(&self.choices[index]))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let pointer = manager.frame_input().pointer;
        let events = manager.with_sprite_table_surface(
            UiDrawLayer::Foreground,
            0.0,
            &art.sprites,
            |surface| {
                let (frame, events) = self.choice_controls.update_frame(
                    surface,
                    [canvas.x, canvas.y],
                    [canvas.scale; 2],
                    UiPointer {
                        x: pointer.x,
                        y: pointer.y,
                        down: inp.down,
                        clicked: inp.press,
                        released: inp.release,
                        ..UiPointer::default()
                    },
                    None,
                );
                for &(index, name, _) in &buttons {
                    let node = &mut self.choice_controls.roots_mut()[index];
                    let control = frame.root_control_state(node);
                    let state = if inp.down && control.pressed {
                        2
                    } else if self.selected == index {
                        1
                    } else {
                        0
                    };
                    node.visual = art.visual(name, state).cloned().unwrap_or(UiVisual::None);
                    node.custom_paint = selection;
                }
                paint_choice_controls(&self.choice_controls, surface, &frame, first, &labels);
                events
            },
        );
        if inp.confirm {
            Some(self.selected as i32 + 1)
        } else if inp.release {
            clicked_choice(events)
        } else {
            None
        }
    }
}

fn present_inn_fallback(
    tree: &mut UiTree,
    choices: &[String],
    ui: &ImmediateUi<'_>,
    pointer: UiPointer,
    armed: bool,
) -> Option<i32> {
    let style = ui.frame_metrics();
    let labels: Vec<_> = choices
        .iter()
        .map(|label| {
            label
                .split_once("##")
                .map_or(label.as_str(), |(visible, _)| visible)
        })
        .collect();
    let (mut width, mut y) = (0_f32, 0.);
    for (index, node) in tree.roots_mut().iter_mut().enumerate() {
        node.visible = index < labels.len();
        if let Some(label) = labels.get(index) {
            let [w, h] = ui.calc_text_size(label);
            let w = w + 2. * style.frame_padding[0];
            let h = h + 2. * style.frame_padding[1];
            node.rect = UiRect::new(0., y, w, h);
            node.custom_paint = true;
            node.press_visual_requires_hover = true;
            width = width.max(w);
            y += h + style.item_spacing[1];
        }
    }
    let origin = ui.cursor_screen_pos();
    ui.dummy([width, (y - style.item_spacing[1]).max(0.)]);
    let pointer = if armed && ui.is_window_hovered() {
        pointer
    } else {
        UiPointer::disabled()
    };
    let font = ui.current_font_size();
    ui.with_window_surface(|surface| {
        let (frame, events) = tree.update_frame(surface, origin, [1.; 2], pointer, None);
        tree.paint_frame_scoped(surface, &frame, &|scope, ctx| {
            let rect = scope.local_bounds();
            let fill = if ctx.pressed {
                style.button_active_color
            } else if ctx.hovered {
                style.button_hovered_color
            } else {
                style.button_color
            };
            scope.fill_rect(rect, fill, style.frame_rounding);
            if style.frame_border_size > 0. {
                scope.stroke_rect(
                    rect,
                    style.border_color,
                    style.frame_border_size,
                    style.frame_rounding,
                );
            }
            scope.text(
                UiFont::Current,
                style.frame_padding,
                Some(font),
                style.text_color,
                labels[ctx.id as usize],
            );
        });
        clicked_choice(events)
    })
}

fn paint_choice_controls(
    tree: &UiTree,
    surface: &dyn UiSurface,
    frame: &UiTreeFrame,
    first: usize,
    labels: &[String],
) {
    tree.paint_frame_scoped(surface, frame, &|scope, ctx| {
        scope.text(
            UiFont::Current,
            [4., 5.],
            Some(13.),
            [0., 0., 0., 1.],
            &labels[ctx.id as usize - first],
        );
    });
}

fn build_choice_controls(count: usize) -> UiTree {
    let mut tree = UiTree::from_roots(
        (0..count.max(1))
            .map(|index| {
                let mut node = hit_button(index as u32, "Choice", NativeRect::default());
                node.clip_custom_paint = true;
                node
            })
            .collect(),
    );
    tree.root_hit_first = true;
    tree
}

fn bind_choice_controls(tree: &mut UiTree, buttons: &[(usize, &str, Rect)]) {
    let roots = tree.roots_mut();
    for node in roots.iter_mut() {
        node.visible = false;
    }
    for &(index, _, [x, y, w, h]) in buttons {
        roots[index].rect = UiRect::new(x, y, w, h);
        roots[index].visible = w > 0. && h > 0.;
    }
}

fn clicked_choice(events: Vec<UiEvent>) -> Option<i32> {
    events.into_iter().find_map(|event| match event {
        UiEvent::Clicked { id, .. } => Some(id as i32 + 1),
        _ => None,
    })
}

#[derive(Clone, Copy)]
struct DialogInput {
    armed: bool,
    down: bool,
    confirm: bool,
    press: bool,
    release: bool,
}

fn translate_rect(mut rect: Rect, offset: [f32; 2]) -> Rect {
    rect[0] += offset[0];
    rect[1] += offset[1];
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_ui_acceptance_pal4_inn_fallback_requires_an_armed_press() {
        let manager = crate::test_imgui::ui_manager();
        let labels = ["Rest".into(), "Leave".into()];
        let mut tree = build_choice_controls(labels.len());
        let mut run = |pos, down, armed| {
            manager.with_io(|io| {
                io.add_mouse_pos_event(pos);
                io.add_mouse_button_event(imgui::MouseButton::Left, down);
            });
            manager.frame(1. / 60., |ui| {
                let frame = ui.frame_input();
                let mut options = ImmediateWindowOptions::default();
                options.auto_resize = true;
                options.position = Some([400., 300.]);
                options.pivot = Some([0.5, 0.5]);
                ui.with_immediate_window("Inn fallback test", options, |window| {
                    let origin = window.cursor_screen_pos();
                    let result =
                        present_inn_fallback(&mut tree, &labels, window, frame.pointer, armed);
                    let rect = tree.screen_rect(1, origin, 1.).unwrap();
                    (
                        result,
                        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5],
                    )
                })
                .unwrap()
            })
        };
        run([0.; 2], false, false);
        run([0.; 2], false, false);
        let (_, leave) = run([0.; 2], false, false);
        assert_eq!(run(leave, true, false).0, None);
        assert_eq!(run(leave, false, true).0, None);
        assert_eq!(run(leave, true, true).0, None);
        assert_eq!(run(leave, false, true).0, Some(2));
    }

    #[test]
    fn retained_ui_acceptance_pal4_talk_paints_portrait_and_indicator_before_the_revealed_text() {
        use radiance::{rendering::Sprite, ui::UiTextureId};
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        use crate::openpal4::platforms::tests::UnrenderedFactory;

        let sprite = Rc::new(Sprite::load_from_image(
            image::RgbaImage::new(8, 8),
            &UnrenderedFactory(false),
        ));
        let image = ImageSetImage {
            name: "Portrait".into(),
            x: 2,
            y: 2,
            width: 4,
            height: 4,
            sprite: Rc::clone(&sprite),
        };
        let visual = |id| UiVisual::Sprite(UiSprite::new(UiTextureId(id), [0., 0., 1., 1.]));
        let widget = |rect| Widget {
            rect,
            visuals: StateVisuals {
                normal: visual(1),
                ..StateVisuals::from_symbols(0, 0, 0, 0)
            },
            text_color: [1.; 4],
        };
        let art = DialogArtwork {
            sprites: vec![Rc::clone(&sprite), sprite],
            widgets: HashMap::from([
                (
                    "ScenarioDialog/ScenarioDialog".into(),
                    widget([0., 474., 800., 126.]),
                ),
                (
                    "ScenarioDialog/ImgClick".into(),
                    widget([740., 584., 13., 12.]),
                ),
            ]),
            common_line_spacing: 0.,
            click_visual: visual(2),
            world_map_tree: RefCell::new(UiTree::default()),
        };
        let mut page = DialogPage::new(DialogKind::Talk, &art, 1);
        page.set_portrait(&art, Some((&image, [700., 380., 100., 220.], true)));
        page.set_text([36., 490., 600., 85.]);
        let glyphs = [Glyph {
            ch: 'A',
            x: 4.,
            y: 6.,
            color: [1.; 4],
        }];
        let (recording, surface) = RecordingUiHost::create();
        paint_page(&page.tree, &surface, [10., 20.], 0.5, 20., &glyphs);
        let calls = recording.calls.borrow();
        assert!(
            matches!(calls.as_slice(), [
            UiCall::ImageRect { texture_com_id: 1, x0: 10., y0: 257., .. },
            UiCall::ImageRect { texture_com_id: 3, x0: 360., y0: 210., u0, u1, .. },
            UiCall::ImageRect { texture_com_id: 2, x0: 380., y0: 312., .. },
            UiCall::TextAt { x: 30., y: 268., size: Some(10.), s, .. },
        ] if u0 > u1 && s == "A"),
            "{calls:?}"
        );
    }

    #[test]
    fn native_dialog_paginates_with_cached_advances_for_baked_and_unbaked_glyphs() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;

        let manager = UiManager::new_headless();
        let context = manager.imgui_context();
        {
            let mut imgui = context.context_mut();
            imgui.io_mut().display_size = [800., 600.];
            imgui.fonts().clear();
            imgui.fonts().build_alpha8_texture();
        }
        context.enable_cached_text(Rc::new(UnrenderedFactory(false)));
        let _frame = manager.update(1. / 60., |ui| {
            assert!(unsafe {
                imgui::sys::ImFont_FindGlyphNoFallback(imgui::sys::igGetFont(), '永' as u32)
                    .is_null()
            });
            let advance = |ch| manager.measure_char_advance(ch, 20.);
            let legacy = |s| ui.calc_text_size(s)[0] * 20. / ui.current_font_size();
            let measured = context
                .measure_cached_text(ui.current_font().id(), 20., 0., "永A")
                .unwrap();
            assert!((advance('永') + advance('A') - measured[0]).abs() < 0.01);
            assert!(advance('永') > legacy("永"));
            let content = dialog_markup::parse("永A", [1.; 4]);
            let width = legacy("永") + advance('A');
            let pages = paginate(&content, width, 20., 20., 0., advance);
            assert_eq!(pages.len(), 2);
            assert_eq!(pages[1][0].ch, 'A');
        });
    }

    #[test]
    fn choice_capture_does_not_follow_a_replaced_visible_row() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (_, ui) = RecordingUiHost::create();
        let mut tree = build_choice_controls(19);
        let rect = [20., 50., 180., 24.];
        let bind =
            |tree: &mut UiTree, index| bind_choice_controls(tree, &[(index, "Answer", rect)]);
        let update = |tree: &mut UiTree, pos, down, clicked| {
            tree.update_frame(
                &ui,
                [0.; 2],
                [1.; 2],
                UiPointer::new(pos, down, clicked),
                None,
            )
        };
        let inside = [30., 60.];
        bind(&mut tree, 0);
        let (frame, events) = update(&mut tree, inside, true, true);
        assert!(frame.root_control_state(&tree.roots()[0]).pressed);
        assert_eq!(clicked_choice(events), None);

        bind(&mut tree, 18);
        let (frame, events) = update(&mut tree, inside, false, false);
        assert!(!frame.root_control_state(&tree.roots()[18]).pressed);
        assert_eq!(clicked_choice(events), None);
        update(&mut tree, inside, true, true);
        assert_eq!(
            clicked_choice(update(&mut tree, [0., 0.], false, false).1),
            None
        );
        update(&mut tree, inside, true, true);
        assert_eq!(
            clicked_choice(update(&mut tree, inside, false, false).1),
            Some(19)
        );
    }

    #[test]
    fn retained_ui_acceptance_pal4_dialog_choice_art_text_and_hit_follow_the_row() {
        use radiance::ui::UiTextureId;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, surface) = RecordingUiHost::create();
        let mut tree = build_choice_controls(3);
        bind_choice_controls(&mut tree, &[(2, "Answer", [80., 30., 120., 24.])]);
        let node = &mut tree.roots_mut()[2];
        node.visual = UiVisual::Sprite(UiSprite::new(UiTextureId(7), [0., 0., 1., 1.]));
        node.custom_paint = true;
        let mut update = |pointer| tree.update_frame(&surface, [10., 20.], [2.; 2], pointer, None);
        let pos = [180., 90.];
        assert_eq!(
            clicked_choice(update(UiPointer::new(pos, true, true)).1),
            None
        );
        let (frame, events) = update(UiPointer::new(pos, false, false));
        paint_choice_controls(&tree, &surface, &frame, 2, &["Third answer".into()]);
        let calls = recording.calls.borrow();
        assert!(
            matches!(calls.as_slice(), [
            UiCall::ImageRect { texture_com_id: 7, x0: 170., y0: 80., x1: 410., y1: 128., .. },
            UiCall::ClipRect { x0: 170., y0: 80., x1: 410., y1: 128. },
            UiCall::BodyEnter("clip_rect"),
            UiCall::TextAt { x: 178., y: 90., size: Some(26.), s, .. },
            UiCall::BodyExit("clip_rect"),
        ] if s == "Third answer"),
            "{calls:?}"
        );
        assert_eq!(clicked_choice(events), Some(3));
    }

    #[test]
    fn stretched_dialog_images_never_filter_neighboring_atlas_cells() {
        for region in [[2, 2, 4, 2], [2, 2, 1, 2], [2, 2, 2, 1], [2, 2, 1, 1]] {
            let outside = |x: i32, y: i32| {
                if x < region[0] as i32
                    || x >= (region[0] + region[2]) as i32
                    || y < region[1] as i32
                    || y >= (region[1] + region[3]) as i32
                {
                    1.
                } else {
                    0.
                }
            };
            for mirror in [false, true] {
                let [uv0, uv1] = image_uvs(region, [8, 8], mirror);
                for scale in [0.75f32, 1., 1.515, 2.] {
                    let width = (29. * scale).round() as usize;
                    let height = (126. * scale).round() as usize;
                    for y in 0..height {
                        for x in 0..width {
                            let u = uv0[0] + (uv1[0] - uv0[0]) * (x as f32 + 0.5) / width as f32;
                            let v = uv0[1] + (uv1[1] - uv0[1]) * (y as f32 + 0.5) / height as f32;
                            let (tx, ty) = (u * 8. - 0.5, v * 8. - 0.5);
                            let (ix, iy) = (tx.floor() as i32, ty.floor() as i32);
                            let (fx, fy) = (tx - ix as f32, ty - iy as f32);
                            let contamination = outside(ix, iy) * (1. - fx) * (1. - fy)
                                + outside(ix + 1, iy) * fx * (1. - fy)
                                + outside(ix, iy + 1) * (1. - fx) * fy
                                + outside(ix + 1, iy + 1) * fx * fy;
                            assert!(
                                contamination < 1e-6,
                                "atlas bleed: {region:?}, scale={scale}, mirror={mirror}, sample=({x},{y})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn text_reveal_uses_native_cadence_and_consumes_the_first_advance() {
        let mut reveal = TextReveal::default();
        reveal.update(0.1, 4);
        assert_eq!(reveal.visible, 0);
        reveal.update(0.01, 4);
        assert_eq!(reveal.visible, 1);
        reveal.update(3.0, 4);
        assert_eq!(
            reveal.visible, 2,
            "native update does not batch glyphs after a stalled frame"
        );
        assert!(
            !reveal.advance(4),
            "first input reveals, rather than dismisses, the page"
        );
        assert_eq!(reveal.visible, 4);
        assert!(reveal.advance(4));
        assert_eq!(reveal.visible, 0, "the next page starts unrevealed");
        for delta in [0., -1., f32::NAN, f32::INFINITY] {
            reveal.update(delta, 4);
        }
        assert_eq!(reveal.visible, 0);
    }

    #[test]
    fn native_sequences_respect_declared_order_durations_and_loop_count() {
        let source = br#"<SequenceImage FrameCount="2" LoopCount="0">
            <ImageFrame Index="1" Duration="0.3" Imageset="ui" Image="second"/>
            <ImageFrame Index="0" Duration="0.2" Imageset="ui" Image="first"/>
            </SequenceImage>"#;
        let mut sequence = SequenceAnimation::parse(source).unwrap();
        assert_eq!(sequence.frame(0.1).image, "first");
        assert_eq!(sequence.frame(0.25).image, "second");
        assert_eq!(sequence.frame(0.6).image, "first");
        sequence.loops = 1;
        assert_eq!(sequence.frame(0.6).image, "second");
        for invalid in [
            r#"<SequenceImage FrameCount="1"><ImageFrame Index="0" Duration="0" Imageset="s" Image="i"/></SequenceImage>"#,
            r#"<SequenceImage FrameCount="1"><ImageFrame Index="2" Duration=".2" Imageset="s" Image="i"/></SequenceImage>"#,
        ] {
            assert!(SequenceAnimation::parse(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn paging_keeps_all_colored_glyphs_inside_the_text_area() {
        let segments =
            dialog_markup::parse("AB\nC<colour red=255 green=0 blue=0>DEF</colour>G", [1.; 4]);
        let pages = paginate(&segments, 20., 23., 10., 3., |_| 10.);
        assert_eq!(pages.len(), 2);
        assert_eq!(
            pages.iter().flatten().map(|g| g.ch).collect::<String>(),
            "ABCDEFG"
        );
        assert!(
            pages
                .iter()
                .flatten()
                .all(|g| g.x + 10. <= 20. && g.y + 10. <= 23.)
        );
        assert_eq!(pages[1][1].color, [1., 0., 0., 1.]);
    }

    #[test]
    fn trailing_newlines_do_not_create_empty_pages() {
        let segments = dialog_markup::parse("A\n\n", [1.; 4]);
        assert_eq!(paginate(&segments, 10., 10., 10., 0., |_| 10.).len(), 1);
        let segments = dialog_markup::parse("\n\nA", [1.; 4]);
        let pages = paginate(&segments, 10., 10., 10., 0., |_| 10.);
        assert_eq!(pages[0][0].y, 0.);
    }

    #[test]
    fn native_canvas_letterboxes_widescreen_and_scales_evenly() {
        let canvas = Canvas::new([1920., 1080.]);
        assert_eq!(canvas.point(0., 0.), [240., 0.]);
        assert_eq!(canvas.point(800., 600.), [1680., 1080.]);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_dialog_layouts_resolve_native_frames_buttons_and_atlases() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut index = crate::loaders::cegui::ui_layout_handle::ImagesetIndex::new(
            "/gamedata/ui/imagesets".into(),
        );
        let sequence = SequenceAnimation::parse(
            &vfs.read_to_end("/gamedata/ui/sequence_images/sanjiao.seqimage")
                .unwrap(),
        )
        .unwrap();
        for (reference, _) in sequence.frames {
            let (atlas, _) = index.load(&vfs, &reference.set).unwrap();
            assert!(atlas.get(&reference.image).is_some());
        }
        for file in ["ScenarioDialog", "CommonDialog", "SelectDialog"] {
            let parsed =
                layout::load_layout(&vfs, &format!("/gamedata/ui/layouts/{file}.xml")).unwrap();
            for window in parsed.windows {
                for reference in [
                    window.image,
                    window.overlay_normal_image,
                    window.overlay_highlight_image,
                    window.overlay_pushed_image,
                ]
                .into_iter()
                .flatten()
                {
                    let (atlas, png) = index.load(&vfs, &reference.set).unwrap();
                    assert!(
                        atlas.get(&reference.image).is_some(),
                        "{file}/{}",
                        window.name
                    );
                    assert!(image::load_from_memory(&png).is_ok());
                }
            }
        }
    }
}
