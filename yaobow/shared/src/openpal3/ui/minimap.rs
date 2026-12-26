use std::{cell::OnceCell, ops::Range};

use crosscom::ComRc;
use radiance::{comdef::IUiHost, math::Vec3};
use radiance_scripting::comdef::services::{ISprite, ISpriteService};
use serde::{Deserialize, Serialize};

use super::canvas::{Canvas, inside};
use crate::openpal3::loaders::nav_loader::NavMap;

const CELL_SIZE: f32 = 12.;
const REVEAL_RADIUS: f32 = 16.;
const SHUTTER_SECONDS: f32 = 1.15;
// Grid coordinates in texture order: corners, edges, then center.
const PANEL_TILES: [(usize, usize); 9] = [
    (0, 0),
    (0, 2),
    (2, 2),
    (2, 0),
    (0, 1),
    (1, 2),
    (2, 1),
    (1, 0),
    (1, 1),
];

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct MapExploration {
    layers: Vec<ExploredLayer>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ExploredLayer {
    width: usize,
    height: usize,
    origin: [f32; 2],
    cells: Vec<u8>,
    #[serde(skip)]
    last_center: Option<[f32; 2]>,
}

impl ExploredLayer {
    fn new(map: &NavMap) -> Self {
        let (width, height) = (map.width as usize, map.height as usize);
        Self {
            width,
            height,
            origin: [map.min_coord.x, map.min_coord.z],
            cells: vec![0; (width * height).div_ceil(8)],
            last_center: None,
        }
    }

    fn matches(&self, map: &NavMap) -> bool {
        self.width == map.width as usize
            && self.height == map.height as usize
            && self.origin == [map.min_coord.x, map.min_coord.z]
            && self.cells.len() == (self.width * self.height).div_ceil(8)
    }

    fn contains(&self, index: usize) -> bool {
        self.cells[index / 8] & (1 << (index % 8)) != 0
    }

    fn reveal(&mut self, center: [f32; 2]) {
        if self.last_center == Some(center) {
            return;
        }
        self.last_center = Some(center);
        let [x, z] = center;
        let xs = bounded_cells(x - REVEAL_RADIUS, x + REVEAL_RADIUS + 1., self.width);
        let zs = bounded_cells(z - REVEAL_RADIUS, z + REVEAL_RADIUS + 1., self.height);
        for z in zs {
            let start = z * self.width;
            for index in start + xs.start..start + xs.end {
                self.cells[index / 8] |= 1 << (index % 8);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MinimapStyle {
    Pal3,
    Pal3a,
    GhostHunt,
}

pub(crate) struct MapView {
    pub center: Vec3,
    pub facing: [f32; 2],
    pub target: Option<Vec3>,
    pub reveal_all: bool,
}

#[derive(Default)]
pub(crate) struct MapInput {
    pub toggle: bool,
    pub pointer_blocked: bool,
}

fn bounded_cells(first: f32, end: f32, limit: usize) -> Range<usize> {
    ((first.floor() as usize).min(limit))..((end.ceil() as usize).min(limit))
}

fn map_center(map: &NavMap, position: Vec3) -> [f32; 2] {
    [
        ((position.x - map.min_coord.x) / CELL_SIZE).trunc(),
        ((position.z - map.min_coord.z) / CELL_SIZE).trunc(),
    ]
}

struct Layout {
    panel: [f64; 4],
    viewport: [f64; 4],
    base: [f64; 4],
    compass: [f64; 4],
}

impl Layout {
    fn new(style: MinimapStyle) -> Self {
        if style != MinimapStyle::Pal3 {
            Self {
                panel: [11., 369., 231., 589.],
                viewport: [
                    26.,
                    399.,
                    if style == MinimapStyle::GhostHunt {
                        206.
                    } else {
                        211.
                    },
                    574.,
                ],
                base: [0., 560., 36., 600.],
                compass: [2., 524., 66., 598.],
            }
        } else {
            Self {
                panel: [36., 381., 218., 563.],
                viewport: [41., 391., 213., 558.],
                base: [0., 577., 68., 600.],
                compass: [4., 534., 65., 595.],
            }
        }
    }

    fn compass_hovered(&self, size: [f32; 2], mouse: [f32; 2]) -> bool {
        let [w, h] = size.map(f64::from);
        let [x, y] = mouse.map(f64::from);
        let scale = (w / 800.).min(h / 600.);
        let [x0, y0, x1, y1] = self.compass;
        scale > 0. && inside(x / scale, (y - h) / scale + 600., x0, y0, x1 - x0, y1 - y0)
    }

    fn pixels_per_cell(&self, style: MinimapStyle, reference: &NavMap) -> [f64; 2] {
        if style != MinimapStyle::Pal3 {
            [1.5, 1.5]
        } else {
            let [left, top, right, bottom] = self.viewport;
            [
                (right - left) / (0.4 * f64::from(reference.width.max(1))),
                (bottom - top) / (0.4 * f64::from(reference.height.max(1))),
            ]
        }
    }

    fn opening(mut self, style: MinimapStyle, elapsed: f32) -> Self {
        let progress = f64::from(elapsed / SHUTTER_SECONDS);
        let extent = (1. - (f64::from(std::f32::consts::PI) * progress).cos()) * 0.5;
        let [left, top, right, bottom] = self.panel;
        let width = (right - left) * extent;
        self.panel[1] = (bottom - (bottom - top) * extent).trunc();
        if style == MinimapStyle::GhostHunt {
            self.panel[0] = (right - width).trunc();
        } else {
            self.panel[2] = (left + width).trunc();
        }
        for (edge, (full, current)) in self
            .viewport
            .iter_mut()
            .zip([left, top, right, bottom].into_iter().zip(self.panel))
        {
            *edge += current - full;
        }
        self
    }
}

struct MapArt {
    base: Option<ComRc<ISprite>>,
    compass: Option<ComRc<ISprite>>,
    probe: [Option<ComRc<ISprite>>; 3],
    panel: [Option<ComRc<ISprite>>; 9],
    open_indicator: Option<ComRc<ISprite>>,
    player: Option<ComRc<ISprite>>,
    target: Option<ComRc<ISprite>>,
}

impl MapArt {
    fn load(sprites: &ISpriteService, style: MinimapStyle) -> Self {
        let scene = "/basedata/basedata/ui/scene";
        let ghost = style == MinimapStyle::GhostHunt;
        let base = if ghost { "base1" } else { "base" };
        let panel_path = if ghost { "flex/zg" } else { "flex" };
        let panel_path = format!("/basedata/basedata/ui/{panel_path}/map");
        Self {
            base: sprites.load_sprite(&format!("{scene}/map/{base}.tga")),
            compass: sprites.load_sprite(&format!("{scene}/map/compass.tga")),
            probe: std::array::from_fn(|i| {
                sprites.load_sprite(&format!("{scene}/map/probe{i}.tga"))
            }),
            panel: std::array::from_fn(|i| sprites.load_sprite(&format!("{panel_path}{i}.tga"))),
            open_indicator: (style != MinimapStyle::Pal3)
                .then(|| sprites.load_sprite(&format!("{panel_path}9.tga")))
                .flatten(),
            player: sprites.load_sprite(&format!("{scene}/role.tga")),
            target: (style != MinimapStyle::Pal3)
                .then(|| sprites.load_sprite(&format!("{scene}/LKRole.tga")))
                .flatten(),
        }
    }

    fn paint_panel(&self, canvas: &Canvas, [left, top, right, bottom]: [f64; 4]) {
        let Some(tile) = self.panel.iter().flatten().next() else {
            return;
        };
        if left >= right || top >= bottom {
            return;
        }
        let border = f64::from(tile.width());
        let w = border.min(((right - left) * 0.5).floor());
        let h = border.min(((bottom - top) * 0.5).floor());
        let xs = [left, left + w, right - w, right];
        let ys = [top, top + h, bottom - h, bottom];
        for (tile, (x, y)) in self.panel.iter().zip(PANEL_TILES) {
            if let Some(tile) = tile
                && xs[x] < xs[x + 1]
                && ys[y] < ys[y + 1]
            {
                let uv = crate::openpal3::combat::ending_ui::bitmap_uv(
                    [tile.width(), tile.height()],
                    [tile.width() as f32, tile.height() as f32],
                );
                canvas.sprite_uv(
                    tile,
                    [xs[x], ys[y], xs[x + 1], ys[y + 1]],
                    uv.map(f64::from),
                );
            }
        }
    }
}

pub(super) struct MinimapHud {
    art: OnceCell<MapArt>,
    open_elapsed: Option<f32>,
}

impl Default for MinimapHud {
    fn default() -> Self {
        Self {
            art: OnceCell::new(),
            open_elapsed: Some(SHUTTER_SECONDS),
        }
    }
}

pub(crate) fn compass_owns_pointer(style: MinimapStyle, size: [f32; 2], mouse: [f32; 2]) -> bool {
    Layout::new(style).compass_hovered(size, mouse)
}

impl MinimapHud {
    pub fn reset(&mut self) {
        self.open_elapsed = Some(SHUTTER_SECONDS);
    }

    pub fn prepare(&self, sprites: &ISpriteService, style: MinimapStyle) {
        self.art.get_or_init(|| MapArt::load(sprites, style));
    }

    pub fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        (maps, mut exploration): (&[NavMap], Option<&mut MapExploration>),
        view: MapView,
        style: MinimapStyle,
        input: MapInput,
        dt: f32,
    ) -> bool {
        let (Some(reference), Some(art), Some(mut canvas)) =
            (maps.first(), self.art.get(), Canvas::fitted(ui, None))
        else {
            return false;
        };
        if !view.center.x.is_finite() || !view.center.z.is_finite() {
            return false;
        }
        canvas.x = 0.;
        canvas.y = f64::from(ui.display_size_y()) - 600. * canvas.scale;
        let mut layout = Layout::new(style);
        let over = !input.pointer_blocked
            && layout.compass_hovered(
                [ui.display_size_x() as f32, ui.display_size_y() as f32],
                [ui.mouse_pos_x(), ui.mouse_pos_y()],
            );
        let clicked = over && ui.mouse_clicked(0);
        if input.toggle || clicked {
            // Both native corner-anchored shutter modes hide immediately on close.
            self.open_elapsed = self.open_elapsed.is_none().then_some(0.);
        }

        if let Some(exploration) = exploration.as_deref_mut() {
            exploration.reveal(maps, view.center);
        }

        let mut fully_open = false;
        if let Some(elapsed) = &mut self.open_elapsed {
            *elapsed = (*elapsed + dt.max(0.)).min(SHUTTER_SECONDS);
            fully_open = *elapsed == SHUTTER_SECONDS;
            if !fully_open {
                layout = layout.opening(style, *elapsed);
            }
            art.paint_panel(&canvas, layout.panel);
        }
        let [left, top, right, bottom] = layout.viewport;
        if self.open_elapsed.is_some() && left < right && top < bottom {
            let scale = layout.pixels_per_cell(style, reference);
            for (index, map) in maps.iter().enumerate() {
                let mask = exploration.as_deref().map(|saved| &saved.layers[index]);
                if view.reveal_all || mask.is_some() {
                    paint_layer(
                        &canvas,
                        &layout,
                        map,
                        if view.reveal_all { None } else { mask },
                        map_center(map, view.center),
                        scale,
                        index > 0,
                    );
                }
            }
            if fully_open && let Some(player) = &art.player {
                let x = ((left + right) * 0.5 * canvas.scale + canvas.x) as f32;
                let y = ((top + bottom) * 0.5 * canvas.scale + canvas.y) as f32;
                let half_size = (7. * canvas.scale) as f32;
                let angle = (-view.facing[0]).atan2(view.facing[1]);
                ui.image_rotated(
                    player.com_id(),
                    x - half_size,
                    y - half_size,
                    x + half_size,
                    y + half_size,
                    x,
                    y,
                    angle,
                    player.u0(),
                    player.v0(),
                    player.u1(),
                    player.v1(),
                );
            }
            if fully_open
                && let (Some(sprite), Some(target)) = (&art.target, view.target)
                && let Some(rect) = target_rect(&layout, reference, view.center, target, scale)
            {
                canvas.sprite(Some(sprite), rect);
            }
        }
        bitmap(&canvas, art.base.as_ref(), layout.base);
        if fully_open {
            bitmap(&canvas, art.open_indicator.as_ref(), [0., 536., 64., 600.]);
        }
        bitmap(&canvas, art.compass.as_ref(), layout.compass);
        let probe = if over {
            if ui.mouse_down(0) { 2 } else { 1 }
        } else {
            0
        };
        canvas.sprite(art.probe[probe].as_ref(), layout.compass);
        clicked
    }
}

impl MapExploration {
    fn reveal(&mut self, maps: &[NavMap], center: Vec3) {
        self.layers.truncate(maps.len());
        for (index, map) in maps.iter().enumerate() {
            if let Some(layer) = self.layers.get_mut(index) {
                if !layer.matches(map) {
                    *layer = ExploredLayer::new(map);
                }
            } else {
                self.layers.push(ExploredLayer::new(map));
            }
            self.layers[index].reveal(map_center(map, center));
        }
    }
}

fn target_rect(
    layout: &Layout,
    map: &NavMap,
    center: Vec3,
    target: Vec3,
    [sx, sz]: [f64; 2],
) -> Option<[f64; 4]> {
    let [left, top, right, bottom] = layout.viewport;
    let [cx, cz] = map_center(map, center);
    let [tx, tz] = map_center(map, target);
    let x = (left + right) * 0.5 + f64::from(tx - cx) * sx;
    let y = (top + bottom) * 0.5 + f64::from(tz - cz) * sz;
    let rect = [x - 8., y - 8., x + 8., y + 8.];
    (rect[0] > left && rect[1] > top && rect[2] < right && rect[3] < bottom).then_some(rect)
}

fn bitmap(canvas: &Canvas, sprite: Option<&ComRc<ISprite>>, rect: [f64; 4]) {
    if let Some(sprite) = sprite {
        let [x0, y0, x1, y1] = rect;
        let uv = crate::openpal3::combat::ending_ui::bitmap_uv(
            [sprite.width(), sprite.height()],
            [(x1 - x0) as f32, (y1 - y0) as f32],
        );
        canvas.sprite_uv(sprite, rect, uv.map(f64::from));
    }
}

fn paint_layer(
    canvas: &Canvas,
    layout: &Layout,
    map: &NavMap,
    mask: Option<&ExploredLayer>,
    center: [f32; 2],
    [sx, sz]: [f64; 2],
    overlay: bool,
) {
    let [cx, cz] = center.map(f64::from);
    let width = map.width as usize;
    let [left, top, right, bottom] = layout.viewport;
    let ox = (left + right) * 0.5 - cx * sx;
    let oz = (top + bottom) * 0.5 - cz * sz;
    let xs = bounded_cells(((left - ox) / sx) as f32, ((right - ox) / sx) as f32, width);
    let zs = bounded_cells(
        ((top - oz) / sz) as f32,
        ((bottom - oz) / sz) as f32,
        map.height as usize,
    );
    for z in zs {
        let mut start = xs.start;
        let mut current = None;
        // Group contiguous cells so flat stretches produce one draw per run, not per tile.
        for x in xs.clone().chain(std::iter::once(xs.end)) {
            let color = if x < xs.end && mask.is_none_or(|layer| layer.contains(z * width + x)) {
                tile_color(map.map[z][x].distance_to_border as u8, overlay)
            } else {
                None
            };
            if color != current {
                if let Some(color) = current {
                    canvas.fill(
                        [
                            (ox + start as f64 * sx).max(left),
                            (oz + z as f64 * sz).max(top),
                            (ox + x as f64 * sx).min(right),
                            (oz + (z + 1) as f64 * sz).min(bottom),
                        ],
                        color,
                    );
                }
                current = color;
                start = x;
            }
        }
    }
}

fn tile_color(clearance: u8, overlay: bool) -> Option<[f64; 4]> {
    let color = match (overlay, clearance) {
        (false, 0) => [0., 128., 128., 200.],
        (false, 1 | 2) => [255., 128., 0., 156.],
        (true, 1..) => [255., 128., 0., 156. * 200. / 255.],
        _ => return None,
    };
    Some(color.map(|component| component / 255.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::nav_loader::{NavMapPoint, nav_load_from_file};
    use common::store_ext::StoreExt2;
    use image::GenericImageView;
    use radiance_scripting::{
        comdef::services::ISpriteImpl,
        services::ui_host_recording::{RecordingUiHost, UiCall},
    };

    struct Tile(i32, i32);
    radiance_scripting::ComObject_Sprite!(super::Tile);

    impl ISpriteImpl for Tile {
        fn com_id(&self) -> i32 {
            self.0
        }
        fn width(&self) -> i32 {
            self.1
        }
        fn height(&self) -> i32 {
            self.1
        }
        fn u0(&self) -> f32 {
            0.
        }
        fn v0(&self) -> f32 {
            0.
        }
        fn u1(&self) -> f32 {
            1.
        }
        fn v1(&self) -> f32 {
            1.
        }
    }

    fn map_at(x: f32, z: f32) -> NavMap {
        NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(x, 0., z),
            max_coord: Vec3::new(x + 1200., 0., z + 1200.),
            width: 100,
            height: 100,
            map: vec![
                vec![
                    NavMapPoint {
                        height: 0.,
                        distance_to_border: 2
                    };
                    100
                ];
                100
            ],
        }
    }

    #[test]
    fn minimap_reveals_inclusive_local_tiles_per_layer_and_keeps_old_cells() {
        let player = Vec3::new(240., 0., 492.);
        let a = map_at(240., 480.);
        let b = map_at(0., 0.);
        let mut first = ExploredLayer::new(&a);
        let mut second = ExploredLayer::new(&b);
        first.reveal(map_center(&a, player));
        second.reveal(map_center(&b, player));
        assert!(first.contains(17 * 100 + 16));
        assert!(!first.contains(17 * 100 + 17));
        assert!(!second.contains(17 * 100 + 16));
        assert!(second.contains(25 * 100 + 36));
        first.reveal([90., 90.]);
        assert!(first.contains(17 * 100 + 16));
        assert!(first.contains(99 * 100 + 99));
        assert!(!first.contains(50 * 100 + 50));
        first.reveal([1000., -1000.]);
        assert!(!first.contains(50 * 100 + 50));
    }

    #[test]
    fn minimap_persists_per_scene_and_loads_old_saves_without_exploration() {
        use crate::openpal3::states::persistent_state::PersistentState;

        for game in ["OpenPAL3", "OpenPAL3A"] {
            let mut state = PersistentState::new(game.into());
            let maps = [map_at(0., 0.)];
            let center = |x| Vec3::new(x, 0., 600.);
            let old_save = serde_json::to_string(&state).unwrap();
            let mut old_state: PersistentState = serde_json::from_str(&old_save).unwrap();
            assert!(old_state.minimap_exploration("m01", "1").layers.is_empty());

            state
                .minimap_exploration("M01", "1")
                .reveal(&maps, center(120.));
            state
                .minimap_exploration("m01", "2")
                .reveal(&maps, center(1080.));
            let restored = serde_json::to_string(&state).unwrap();
            let mut restored: PersistentState = serde_json::from_str(&restored).unwrap();
            let first = restored.minimap_exploration("m01", "1");
            first.reveal(&maps, center(600.));
            assert!(first.layers[0].contains(5010));
            assert!(first.layers[0].contains(5050));
            assert!(!first.layers[0].contains(5090));
            let second = restored.minimap_exploration("M01", "2");
            assert!(second.layers[0].contains(5090));
            assert!(!second.layers[0].contains(5010));

            let first = restored.minimap_exploration("m01", "1");
            first.reveal(&[map_at(240., 0.)], center(1080.));
            assert!(!first.layers[0].contains(5010));
            assert!(first.layers[0].contains(5070));
        }
    }

    fn test_hud() -> MinimapHud {
        let hud = MinimapHud::default();
        hud.art.get_or_init(|| MapArt {
            base: None,
            compass: None,
            probe: [None, None, None],
            panel: std::array::from_fn(|_| None),
            open_indicator: None,
            player: None,
            target: None,
        });
        hud
    }

    #[test]
    fn minimap_tiles_form_a_border_and_the_shutter_expands_from_its_native_corner() {
        let maps = [map_at(0., 0.)];
        for (style, halfway) in [
            (MinimapStyle::Pal3, [36., 471., 127., 563.]),
            (MinimapStyle::Pal3a, [11., 478., 121., 589.]),
            (MinimapStyle::GhostHunt, [120., 478., 231., 589.]),
        ] {
            let pal3 = style == MinimapStyle::Pal3;
            let tile_size = if pal3 { 32 } else { 64 };
            let mut hud = test_hud();
            let art = hud.art.get_mut().unwrap();
            art.panel =
                std::array::from_fn(|i| Some(ComRc::from_object(Tile(i as i32, tile_size))));
            art.open_indicator = (!pal3).then(|| ComRc::from_object(Tile(9, 64)));
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(800, 600);
            let mut draw = |toggle, dt| {
                recorder.calls.borrow_mut().clear();
                hud.paint(
                    &ui,
                    (&maps, None),
                    MapView {
                        center: Vec3::new(600., 0., 600.),
                        facing: [0., 1.],
                        target: None,
                        reveal_all: true,
                    },
                    style,
                    MapInput {
                        toggle,
                        pointer_blocked: false,
                    },
                    dt,
                );
                recorder
                    .calls
                    .borrow()
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } => Some((*texture_com_id, [*x0, *y0, *x1, *y1])),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let opened = draw(false, 0.);
            assert_eq!(opened.len(), if pal3 { 9 } else { 10 });
            let [left, top, right, bottom] = Layout::new(style).panel.map(|v| v as f32);
            let edge = tile_size as f32;
            assert_eq!(opened[0], (0, [left, top, left + edge, top + edge]));
            assert_eq!(
                opened[8],
                (8, [left + edge, top + edge, right - edge, bottom - edge])
            );
            assert_eq!(opened[2], (2, [right - edge, bottom - edge, right, bottom]));
            if !pal3 {
                assert_eq!(opened[9], (9, [0., 536., 64., 600.]));
            }
            assert!(
                draw(true, 0.).is_empty(),
                "closing must hide the panel immediately"
            );
            let partial = draw(true, SHUTTER_SECONDS * 0.5);
            assert!(partial.iter().all(|(id, _)| *id < 9));
            let (first, last) = (partial[0].1, partial[2].1);
            assert_eq!([first[0], first[1], last[2], last[3]], halfway);
            let [left, top, right, bottom] = halfway;
            let mut saw_nav = false;
            for call in recorder.calls.borrow().iter() {
                if let UiCall::FillRect { x0, y0, x1, y1, .. } = *call {
                    saw_nav = true;
                    assert!(x0 >= left && y0 >= top && x1 <= right && y1 <= bottom);
                }
            }
            assert!(saw_nav, "navigation should appear as the panel expands");
            assert_eq!(draw(false, SHUTTER_SECONDS * 0.5), opened);
            assert!(draw(true, 0.).is_empty());
            assert_eq!(draw(true, SHUTTER_SECONDS * 0.5), partial);
            assert!(draw(true, SHUTTER_SECONDS).is_empty());
            assert!(
                draw(true, 0.).is_empty(),
                "reopening starts from the corner"
            );
        }
    }

    #[test]
    fn minimap_clips_each_title_and_keeps_revealing_when_shutter_is_closed() {
        for style in [MinimapStyle::Pal3, MinimapStyle::Pal3a] {
            let maps = [map_at(0., 0.)];
            let mut explored = MapExploration::default();
            let mut hud = test_hud();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(800, 600);
            let paint = |hud: &mut MinimapHud, explored: &mut MapExploration, x: f32, dt| {
                recorder.calls.borrow_mut().clear();
                hud.paint(
                    &ui,
                    (&maps, Some(explored)),
                    MapView {
                        center: Vec3::new(x, 0., 600.),
                        facing: [0., 1.],
                        target: None,
                        reveal_all: false,
                    },
                    style,
                    MapInput::default(),
                    dt,
                );
            };
            recorder.mouse_pos.replace((300., 500.));
            recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
            paint(&mut hud, &mut explored, 600., 0.);
            let fills = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::FillRect { x0, y0, x1, y1, .. } => Some([*x0, *y0, *x1, *y1]),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let [left, top, right, bottom] = Layout::new(style).viewport.map(|c| c as f32);
            assert!(!fills.is_empty());
            assert!(fills.iter().all(|[x0, y0, x1, y1]| *x0 >= left
                && *y0 >= top
                && *x1 <= right
                && *y1 <= bottom));
            let expected_width = if style == MinimapStyle::Pal3a {
                49.5
            } else {
                141.9
            };
            assert!((fills[0][2] - fills[0][0] - expected_width).abs() < 0.01);
            recorder.mouse_pos.replace((28., 570.));
            paint(&mut hud, &mut explored, 600., 2.);
            recorder.mouse_clicked_buttons.borrow_mut()[0] = false;
            paint(&mut hud, &mut explored, 864., 2.);
            assert!(recorder.calls.borrow().is_empty());
            assert!(explored.layers[0].contains(50 * 100 + 88));
            recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
            paint(&mut hud, &mut explored, 864., 2.);
            assert!(!recorder.calls.borrow().is_empty());
        }
    }

    #[test]
    fn minimap_ghost_hunt_reveals_remote_cells_and_clips_boss_marker() {
        let maps = [map_at(0., 0.)];
        let style = MinimapStyle::GhostHunt;
        let layout = Layout::new(style);
        let center = Vec3::new(600., 0., 600.);
        let target = Vec3::new(720., 0., 480.);
        let scale = layout.pixels_per_cell(style, &maps[0]);
        assert_eq!(
            target_rect(&layout, &maps[0], center, target, scale),
            Some([123., 463.5, 139., 479.5])
        );
        assert!(
            target_rect(&layout, &maps[0], center, Vec3::new(1320., 0., 600.), scale).is_none()
        );
        let mut hud = test_hud();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let mut draw = |toggle| {
            recorder.calls.borrow_mut().clear();
            hud.paint(
                &ui,
                (&maps, None),
                MapView {
                    center,
                    facing: [0., 1.],
                    target: Some(target),
                    reveal_all: true,
                },
                style,
                MapInput {
                    toggle,
                    pointer_blocked: false,
                },
                2.,
            );
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::FillRect { x0, x1, .. } if x1 - x0 > 100.))
        };
        assert!(draw(false));
        assert!(!draw(true));
        assert!(!draw(false));
        assert!(draw(true));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn minimap_reads_shipped_navigation_and_hud_artwork() {
        for (variable, nav_path, pal3a) in [
            ("PAL3_ASSET_PATH", "/scene/m01/1/1.nav", false),
            ("PAL3A_ASSET_PATH", "/scene/scn/scn/m12/1/1.nav", true),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let nav = nav_load_from_file(&vfs, nav_path);
            assert!(nav.maps.iter().any(|map| {
                map.map
                    .iter()
                    .flatten()
                    .any(|point| matches!(point.distance_to_border as u8, 1 | 2))
            }));
            for path in [
                "scene/map/base",
                "scene/map/compass",
                "scene/map/probe0",
                "scene/map/probe1",
                "scene/map/probe2",
                "scene/role",
            ] {
                let bytes = vfs
                    .read_to_end(format!("/basedata/basedata/ui/{path}.tga"))
                    .unwrap();
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
            }
            for prefix in if pal3a {
                &["flex/map", "flex/zg/map"][..]
            } else {
                &["flex/map"][..]
            } {
                let last = if pal3a { 9 } else { 8 };
                let size = if pal3a { 64 } else { 32 };
                for tile in 0..=last {
                    let path = format!("/basedata/basedata/ui/{prefix}{tile}.tga");
                    let bytes = vfs.read_to_end(path.as_str()).unwrap();
                    let image =
                        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                            .unwrap();
                    assert_eq!(image.dimensions(), (size, size), "{path}");
                }
            }
            if pal3a {
                let nav = nav_load_from_file(&vfs, "/scene/scn/scn/y01/1/1.nav");
                assert!(!nav.maps.is_empty());
                for path in ["scene/map/base1", "scene/LKRole"] {
                    let bytes = vfs
                        .read_to_end(format!("/basedata/basedata/ui/{path}.tga"))
                        .unwrap();
                    image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
                }
            }
        }
    }
}
