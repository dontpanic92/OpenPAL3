use crosscom::ComRc;
use radiance::ui::{
    ControlKind, UiButtonFocus, UiInputFrame, UiInputMode, UiInputRouter, UiNode, UiRect,
    UiSurface, UiTree, UiVisual,
};
use radiance_scripting::{
    comdef::services::ISprite,
    movie_view::{MovieFit, MovieView},
};

use super::{
    canvas::{sprite_button, sprite_visual},
    confirmation::pick_button,
    cover::PAL3_BUTTON,
    menu::wrap_description,
};
use crate::openpal3::comdef::{IPal3MinigameGallery, IPal3MovieGallery, IPal3UiAtlas};

#[derive(Clone)]
pub(super) enum Snapshot {
    Movies(ComRc<IPal3MovieGallery>),
    Minigames(ComRc<IPal3MinigameGallery>),
}

pub(super) enum GalleryAction {
    None,
    Play,
    Return { clicked: bool },
}

const BACK: u32 = u32::MAX;
const DESCRIPTION: u32 = 60;
const FOCUS: u32 = 61;
const PREVIEW: u32 = 62;

struct GalleryView {
    tree: UiTree,
    order: Vec<u32>,
    columns: u32,
    wrap_width: usize,
    text: String,
    preview: Option<u32>,
    _sprites: Vec<ComRc<ISprite>>,
}

impl GalleryView {
    fn update_presentation(&mut self, entry: Option<u32>, pad: bool, text: &str) {
        if self.preview != entry {
            for id in 0..3 {
                self.tree.set_visible(PREVIEW + id, entry == Some(id));
            }
            self.preview = entry;
        }
        let outline = entry
            .filter(|_| pad)
            .and_then(|id| self.tree.node(id))
            .map(|node| node.rect);
        let focus = self.tree.node_mut(FOCUS).expect("gallery focus node");
        focus.visible = outline.is_some();
        if let Some(rect) = outline {
            focus.rect = rect;
        }
        if self.text != text {
            self.text.clear();
            self.text.push_str(text);
            self.tree.set_caption(
                DESCRIPTION,
                (!text.is_empty()).then(|| wrap_description(text, self.wrap_width).join("\n")),
            );
        }
    }
}

fn grid_target(order: &[u32], columns: u32, id: u32, [x, y]: [i8; 2]) -> u32 {
    let tiles = &order[..order.len() - 1];
    if id == BACK {
        return if y > 0 {
            tiles.last().copied().unwrap_or(BACK)
        } else {
            BACK
        };
    }
    tiles
        .iter()
        .copied()
        .filter(|&next| {
            let delta = next as i32 - id as i32;
            if y != 0 {
                next % columns == id % columns && delta.signum() == -i32::from(y)
            } else {
                next / columns == id / columns && delta.signum() == i32::from(x)
            }
        })
        .min_by_key(|&next| next.abs_diff(id))
        .unwrap_or(if y < 0 { BACK } else { id })
}

#[derive(Default)]
pub(super) struct Gallery {
    snapshot: Option<Snapshot>,
    pub movie: MovieView,
    pub selected: i32,
    pub feedback: String,
    view: Option<GalleryView>,
    focus: UiButtonFocus,
    router: UiInputRouter,
}

impl Gallery {
    pub fn begin(&mut self, snapshot: Snapshot) {
        *self = Self {
            snapshot: Some(snapshot),
            selected: -1,
            ..Self::default()
        };
    }

    pub fn paint(
        &mut self,
        surface: &dyn UiSurface,
        atlas: &ComRc<IPal3UiAtlas>,
        viewport: UiRect,
        scale: f32,
        frame: UiInputFrame,
        escape: bool,
    ) -> GalleryAction {
        let origin = [viewport.x, viewport.y];
        if self.movie.is_active() {
            if let Some(view) = &mut self.view {
                self.router.route(&mut view.tree, frame, false);
            }
            self.movie.update(escape || frame.pad.back);
            self.movie
                .draw(surface, viewport, MovieFit::NativeSize { scale });
            return GalleryAction::None;
        }
        if escape {
            return GalleryAction::Return { clicked: false };
        }
        let Some(snapshot) = &self.snapshot else {
            return GalleryAction::None;
        };
        let view = self.view.get_or_insert_with(|| build_view(snapshot, atlas));
        let route = self.router.route(&mut view.tree, frame, true);
        if route.back {
            return GalleryAction::Return { clicked: false };
        }
        let mut active = route
            .focus_pointer
            .and_then(|[x, y]| view.tree.pointer_target(origin, scale, x, y));
        let using_pad = route.mode == Some(UiInputMode::Pad);
        if using_pad {
            let id = self
                .focus
                .selected(&view.tree, &view.order)
                .map_or(view.order[0], |id| {
                    grid_target(&view.order, view.columns, id, route.direction)
                });
            self.focus.select(&view.tree, &view.order, id);
            active = Some(id);
        } else if let Some(id) = active {
            self.focus.select(&view.tree, &view.order, id);
        }
        self.focus.sync(&mut view.tree, &view.order, using_pad);
        let activate = if route.confirm && route.direction == [0, 0] {
            active
        } else {
            None
        };
        let entry = active.filter(|&id| id != BACK);
        let desc = if !self.feedback.is_empty() {
            &self.feedback
        } else {
            match (snapshot, entry) {
                (Snapshot::Movies(s), Some(id)) => s.title(id as i32),
                (Snapshot::Minigames(s), Some(id)) => s.description(id as i32),
                _ => "",
            }
        };
        view.update_presentation(entry, using_pad, desc);
        let mut picked = None;
        surface.clip_rect(viewport, &mut || {
            picked = pick_button(
                &mut view.tree,
                surface,
                origin,
                scale,
                route.pointer,
                activate,
            );
        });
        if let Some(id) = picked.filter(|&id| id != BACK) {
            self.selected = id as i32;
            self.feedback.clear();
        }
        match picked {
            Some(BACK) => GalleryAction::Return { clicked: true },
            Some(_) => GalleryAction::Play,
            None => GalleryAction::None,
        }
    }
}

fn build_view(snapshot: &Snapshot, atlas: &IPal3UiAtlas) -> GalleryView {
    let movies = matches!(snapshot, Snapshot::Movies(_));
    let pal3a_movies = movies && !atlas.has_sprite(PAL3_BUTTON);
    let root = if movies {
        "ui/menu/qcym/"
    } else {
        "ui/menu/bbty/"
    };
    let (columns, count) = if pal3a_movies {
        (6, 30)
    } else if movies {
        (8, 52)
    } else {
        (3, 3)
    };
    let mut nodes = Vec::new();
    let mut sprites = Vec::new();
    let mut order = Vec::new();
    let background = if pal3a_movies {
        "ui/menu/background.tga".into()
    } else {
        format!("{root}background.tga")
    };
    let static_art = |id, path: &str, [x, y, w, h]: [f32; 4], positioned, sprites: &mut Vec<_>| {
        let sprite = atlas.sprite(path);
        let rect = if positioned
            && atlas.has_position(path)
            && let Some(s) = &sprite
        {
            UiRect::new(
                atlas.pos_x(path) as f32,
                atlas.pos_y(path) as f32,
                s.width() as f32,
                s.height() as f32,
            )
        } else {
            UiRect::new(x, y, w, h)
        };
        let mut node = UiNode::new(id, path, rect, ControlKind::Static);
        node.visual = sprite_visual(&sprite);
        sprites.extend(sprite);
        node
    };
    nodes.push(static_art(
        53,
        &background,
        [0., 0., 800., 600.],
        false,
        &mut sprites,
    ));
    if pal3a_movies {
        for (id, path, rect, positioned) in [
            (54, "ui/menu/qcym/wz_qcym.tga", [522., 7., 188., 47.], true),
            (55, "ui/menu/qcym/smk.tga", [171., 474., 457., 59.], false),
        ] {
            nodes.push(static_art(id, path, rect, positioned, &mut sprites));
        }
    }
    for i in 0..count {
        let unlocked = match snapshot {
            Snapshot::Movies(s) => s.unlocked(i as i32),
            Snapshot::Minigames(s) => s.unlocked(i as i32),
        };
        if movies && !pal3a_movies && !unlocked {
            continue;
        }
        let (col, row) = ((i % columns) as f32, (i / columns) as f32);
        let (rect, stem) = if pal3a_movies {
            let stem = if unlocked {
                format!("{}{}", (b'A' + row as u8) as char, col as u8)
            } else {
                "dt".into()
            };
            (
                UiRect::new(50. + col * 118., 59. + row * 81., 103., 76.),
                stem,
            )
        } else if movies {
            let letter = b"ABCDEFJ"[row as usize] as char;
            (
                UiRect::new(44. + col * 89., 60. + row * 68., 86., 63.),
                format!("qcym_{letter}{}", col as u8),
            )
        } else {
            let stem = if unlocked {
                ["mountain", "xyx_jd", "xyx_hx"][i as usize]
            } else {
                "no"
            };
            (UiRect::new(18. + col * 257., 190., 256., 344.), stem.into())
        };
        let art = [atlas.sprite(&format!("{root}{stem}.tga")), None, None];
        let mut node = sprite_button(i, &stem, rect, &art);
        node.enabled = unlocked;
        if unlocked {
            order.push(i);
        }
        nodes.push(node);
        sprites.extend(art.into_iter().flatten());
    }
    if !movies {
        for (i, name) in ["sdcty", "jd", "hx"].into_iter().enumerate() {
            let mut node = static_art(
                PREVIEW + i as u32,
                &format!("{root}{name}.tga"),
                [136., 58., 512., 100.],
                false,
                &mut sprites,
            );
            node.visible = false;
            nodes.push(node);
        }
    }
    let art = std::array::from_fn(|i| atlas.sprite(&format!("ui/menu/sub_exit{i}.tga")));
    let mut back = if pal3a_movies {
        UiRect::new(745., 539., 56., 62.)
    } else {
        UiRect::new(745., 537., 56., 64.)
    };
    let path = "ui/menu/sub_exit0.tga";
    if pal3a_movies && atlas.has_position(path) {
        back.x = atlas.pos_x(path) as f32;
        back.y = atlas.pos_y(path) as f32;
    }
    nodes.push(sprite_button(BACK, "back", back, &art));
    sprites.extend(art.into_iter().flatten());
    order.push(BACK);
    let mut focus = UiNode::new(FOCUS, "focus", UiRect::default(), ControlKind::Static);
    focus.visible = false;
    focus.visual = UiVisual::Outline {
        color: [1., 0.86, 0.36, 1.],
        thickness: 2.,
    };
    nodes.push(focus);
    let (rect, wrap_width, pitch, color) = if pal3a_movies {
        (
            UiRect::new(199., 481., 403., 50.),
            48,
            16.,
            [1., 1., 81. / 255., 1.],
        )
    } else if movies {
        (
            UiRect::new(408., 476., 336., 50.),
            42,
            16.,
            [0., 0., 0., 1.],
        )
    } else {
        (UiRect::new(192., 66., 428., 82.), 48, 18., [0., 0., 0., 1.])
    };
    let mut description = UiNode::new(DESCRIPTION, "description", rect, ControlKind::Panel);
    description.caption_line_height = Some(pitch);
    description.caption_style.color = color;
    nodes.push(description);
    GalleryView {
        tree: UiTree::from_roots(nodes),
        order,
        columns,
        wrap_width,
        text: String::new(),
        preview: None,
        _sprites: sprites,
    }
}
