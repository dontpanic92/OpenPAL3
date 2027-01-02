use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal3::scene_names::SceneNames;
use radiance::{comdef::IUiHost, radiance::UiManager};
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use crate::{
    GameType,
    openpal3::{
        G_STORY, asset_manager::AssetManager, encampment::language_entry,
        loaders::sce_loader::SceFile, states::persistent_state::PersistentState,
    },
};

pub(super) fn apply_activation_options(game: GameType, state: &mut PersistentState) {
    if game != GameType::PAL3A
        || state.get_global(G_STORY) != Some(60100)
        || !state
            .scene_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Q05"))
        || !state
            .sub_scene_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Q05"))
    {
        return;
    }

    // PAL3A 0x44f55d rewrites the saved table on entry, leaving slot 3 untouched.
    for id in 0..PAL3A_ELEMENTS.len() as i32 {
        let option = match id {
            2 | 4 | 5 | 7 | 8 => 2,
            3 => continue,
            6 => 1,
            _ => 0,
        };
        state.set_big_map_element(game, id, option);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Destination {
    id: i32,
    proc: u32,
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Hidden,
    ViewOnly,
    Travel,
}

impl Access {
    fn from_option(option: Option<i32>) -> Self {
        // PAL3 0x4499a0 and PAL3A 0x44ec73 set visibility and travel separately.
        match option {
            Some(1) => Self::ViewOnly,
            Some(2) => Self::Travel,
            _ => Self::Hidden,
        }
    }
}

#[derive(Clone, Copy)]
struct Element {
    rect: [i32; 4],
    asset: &'static str,
}

// Native PAL3 0x4462c0..0x449800: 38 objects at 0x200 + index*0x1dc.
const PAL3_ELEMENTS: [Element; 38] = [
    Element {
        rect: [122, 472, 116, 73],
        asset: "anningchun",
    },
    Element {
        rect: [1230, 566, 128, 113],
        asset: "anxi",
    },
    Element {
        rect: [852, 569, 174, 126],
        asset: "binhua",
    },
    Element {
        rect: [671, 419, 142, 106],
        asset: "bishan",
    },
    Element {
        rect: [6, 214, 112, 113],
        asset: "bingfenggu",
    },
    Element {
        rect: [440, 675, 110, 103],
        asset: "chaohai",
    },
    Element {
        rect: [1113, 195, 97, 85],
        asset: "chuanchangjiang",
    },
    Element {
        rect: [1405, 138, 113, 83],
        asset: "chuanhai",
    },
    Element {
        rect: [923, 417, 214, 149],
        asset: "dadukou",
    },
    Element {
        rect: [204, 173, 104, 80],
        asset: "deyang",
    },
    Element {
        rect: [1006, 155, 139, 101],
        asset: "fengdu",
    },
    Element {
        rect: [81, 832, 134, 108],
        asset: "guchengzhen",
    },
    Element {
        rect: [94, 590, 182, 136],
        asset: "gutenglin",
    },
    Element {
        rect: [1089, 18, 112, 107],
        asset: "guijiewaiwei",
    },
    Element {
        rect: [1386, 625, 85, 155],
        asset: "haidicheng",
    },
    Element {
        rect: [903, 0, 120, 110],
        asset: "rongyandiyu",
    },
    Element {
        rect: [1121, 329, 90, 140],
        asset: "jianzhong",
    },
    Element {
        rect: [357, 47, 143, 117],
        asset: "jiudingshan",
    },
    Element {
        rect: [728, 555, 120, 111],
        asset: "jiulongpo",
    },
    Element {
        rect: [907, 784, 155, 139],
        asset: "leizhou",
    },
    Element {
        rect: [311, 778, 174, 132],
        asset: "manzhou",
    },
    Element {
        rect: [226, 880, 141, 145],
        asset: "mohuankongjian",
    },
    Element {
        rect: [1336, 20, 100, 94],
        asset: "penglai",
    },
    Element {
        rect: [1426, 40, 65, 112],
        asset: "penglaimigong",
    },
    Element {
        rect: [170, 243, 75, 69],
        asset: "pilitang",
    },
    Element {
        rect: [1007, 100, 209, 61],
        asset: "huangquanlu",
    },
    Element {
        rect: [438, 858, 232, 166],
        asset: "shenjietianmen",
    },
    Element {
        rect: [748, 918, 100, 96],
        asset: "shenshu",
    },
    Element {
        rect: [406, 170, 142, 189],
        asset: "shushan",
    },
    Element {
        rect: [304, 273, 204, 256],
        asset: "shushangudao",
    },
    Element {
        rect: [518, 151, 135, 176],
        asset: "suoyaota",
    },
    Element {
        rect: [588, 504, 124, 96],
        asset: "tangjiabao",
    },
    Element {
        rect: [164, 716, 161, 92],
        asset: "xianrendong",
    },
    Element {
        rect: [656, 46, 141, 144],
        asset: "xinxianjie",
    },
    Element {
        rect: [585, 409, 41, 35],
        asset: "xingsen",
    },
    Element {
        rect: [18, 125, 146, 105],
        asset: "xuelingzhen",
    },
    Element {
        rect: [771, 298, 188, 120],
        asset: "yuzhou",
    },
    Element {
        rect: [1248, 200, 138, 113],
        asset: "zhenjiang",
    },
];

// Native PAL3A 0x44dfed: 1024x768 UI coordinates, mapped onto its 1024-square
// artwork. The 800x600 variant at 0x44d543 uses the same elements with -x assets.
const PAL3A_ELEMENTS: [Element; 16] = [
    Element {
        rect: [374, 504, 88, 69],
        asset: "tangjiabao",
    },
    Element {
        rect: [270, 400, 67, 96],
        asset: "dengyunlu",
    },
    Element {
        rect: [269, 183, 95, 141],
        asset: "shushan",
    },
    Element {
        rect: [250, 102, 78, 78],
        asset: "dimaimenhu",
    },
    Element {
        rect: [625, 387, 75, 48],
        asset: "lvluozhang",
    },
    Element {
        rect: [721, 347, 79, 128],
        asset: "lvluoshan",
    },
    Element {
        rect: [364, 305, 64, 64],
        asset: "lishushan",
    },
    Element {
        rect: [614, 53, 65, 64],
        asset: "shengzhou",
    },
    Element {
        rect: [523, 71, 99, 79],
        asset: "nalingheyuan",
    },
    Element {
        rect: [603, 163, 128, 78],
        asset: "jingcheng",
    },
    Element {
        rect: [712, 111, 71, 64],
        asset: "shicun",
    },
    Element {
        rect: [181, 223, 149, 193],
        asset: "shushangudao",
    },
    Element {
        rect: [359, 172, 83, 104],
        asset: "suoyaota",
    },
    Element {
        rect: [486, 330, 85, 70],
        asset: "yuzhou",
    },
    Element {
        rect: [565, 637, 85, 69],
        asset: "shidong",
    },
    Element {
        rect: [476, 595, 64, 64],
        asset: "yuguangcheng",
    },
];

fn elements(game: GameType) -> &'static [Element] {
    match game {
        GameType::PAL3 => &PAL3_ELEMENTS,
        GameType::PAL3A => &PAL3A_ELEMENTS,
        _ => &[],
    }
}

fn artwork_rect(viewport: [f32; 2], artwork: [f32; 2]) -> Option<[f32; 4]> {
    let [w, h] = viewport;
    fit_artwork([if w >= 760. { w - 360. } else { w }, h], artwork)
}

fn fit_artwork([w, h]: [f32; 2], artwork: [f32; 2]) -> Option<[f32; 4]> {
    let [aw, ah] = artwork;
    if w <= 0. || h <= 0. || aw <= 0. || ah <= 0. {
        return None;
    }
    let scale = (w / aw).min(h / ah);
    let width = aw * scale;
    let height = ah * scale;
    Some([(w - width) * 0.5, (h - height) * 0.5, width, height])
}

const PAL3_MAP_SIZE: [f32; 2] = [1536., 1024.];
const PAL3_VIEW_SIZE: [f32; 2] = [800., 600.];

#[derive(Clone, Copy)]
struct MapView {
    screen: [f32; 4],
    origin: [f32; 2],
    size: [f32; 2],
}

impl MapView {
    fn view_point(self, point: [f32; 2]) -> Option<[f32; 2]> {
        let [x, y, w, h] = self.screen;
        if !(point[0] >= x && point[0] < x + w && point[1] >= y && point[1] < y + h) {
            return None;
        }
        Some([
            (point[0] - x) * self.size[0] / w,
            (point[1] - y) * self.size[1] / h,
        ])
    }

    fn map_point(self, point: [f32; 2]) -> Option<[f32; 2]> {
        let [x, y] = self.view_point(point)?;
        Some([x + self.origin[0], y + self.origin[1]])
    }

    fn edge_direction(self, point: [f32; 2]) -> Option<[f32; 2]> {
        let [x, y] = self.view_point(point)?;
        // Keep the one-native-pixel edge reachable when the host scales the crop down.
        let edge_x = (self.size[0] / self.screen[2]).max(1.);
        let edge_y = (self.size[1] / self.screen[3]).max(1.);
        let third = |p, split| {
            if p < split {
                -1.
            } else if p >= 2. * split {
                1.
            } else {
                0.
            }
        };
        if y >= self.size[1] - edge_y {
            Some([third(x, 266.), 1.])
        } else if y < edge_y {
            Some([third(x, 266.), -1.])
        } else if x >= self.size[0] - edge_x {
            Some([1., third(y, 200.)])
        } else if x < edge_x {
            Some([-1., third(y, 200.)])
        } else {
            None
        }
    }

    fn clip_sprite(self, bounds: [f32; 4]) -> Option<([f32; 4], [f32; 4])> {
        let [x, y, w, h] = bounds;
        let [left, top] = self.origin;
        let x0 = x.max(left);
        let y0 = y.max(top);
        let x1 = (x + w).min(left + self.size[0]);
        let y1 = (y + h).min(top + self.size[1]);
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        let [sx, sy, sw, sh] = self.screen;
        let screen_x = |x| sx + (x - left) * sw / self.size[0];
        let screen_y = |y| sy + (y - top) * sh / self.size[1];
        Some((
            [screen_x(x0), screen_y(y0), screen_x(x1), screen_y(y1)],
            [(x0 - x) / w, (y0 - y) / h, (x1 - x) / w, (y1 - y) / h],
        ))
    }

    fn draw(self, host: &ComRc<IUiHost>, sprite: &ComRc<ISprite>, bounds: [f32; 4], dpi: f32) {
        let Some(([x0, y0, x1, y1], [u0, v0, u1, v1])) = self.clip_sprite(bounds) else {
            return;
        };
        let u = |p| sprite.u0() + p * (sprite.u1() - sprite.u0());
        let v = |p| sprite.v0() + p * (sprite.v1() - sprite.v0());
        host.image_rect(
            sprite.com_id(),
            x0 / dpi,
            y0 / dpi,
            x1 / dpi,
            y1 / dpi,
            u(u0),
            v(v0),
            u(u1),
            v(v1),
        );
    }
}

fn hit_element(
    game: GameType,
    artwork: [f32; 4],
    canvas: [f32; 2],
    point: [f32; 2],
    visible: impl Fn(i32) -> bool,
) -> Option<i32> {
    let [x, y, w, h] = artwork;
    if w <= 0. || h <= 0. || point[0] < x || point[0] >= x + w || point[1] < y || point[1] >= y + h
    {
        return None;
    }
    let px = (point[0] - x) * canvas[0] / w;
    let py = (point[1] - y) * canvas[1] / h;
    hit_map_point(game, [px, py], visible)
}

fn hit_map_point(game: GameType, [px, py]: [f32; 2], visible: impl Fn(i32) -> bool) -> Option<i32> {
    elements(game)
        .iter()
        .enumerate()
        .rev()
        .filter(|(id, _)| visible(*id as i32))
        .find_map(|(id, element)| {
            let [x, y, w, h] = element.rect;
            (px >= x as f32 && px < (x + w) as f32 && py >= y as f32 && py < (y + h) as f32)
                .then_some(id as i32)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorldMapChoice {
    Cancel,
    Destination(u32),
    ConfirmationAnswered,
}

// SceneName.txt section keys in the retail marker event table at 0x598c14.
const PAL3_MARKER_SCENES: [&str; 38] = [
    "Q07", "Q16", "Q02", "M01", "M22", "M18", "M04", "M05", "M03", "Q06", "Q13", "Q12", "M10",
    "Q14", "M23", "M21", "M24", "M08", "M02", "Q09", "Q11", "M15", "Q04", "M06", "M09", "M20",
    "Q10", "M16", "Q08", "M11", "M17", "Q05", "M19", "M25", "M26", "Q15", "Q01", "Q03",
];

// PAL3A marker-event scene keys at 0x593874, in element order.
const PAL3A_MARKER_SCENES: [&str; 16] = [
    "Q01", "M01", "Q02", "M02", "M03", "Q03", "Q04", "Q05", "M06", "Q06", "Q07", "M10", "M11",
    "Q09", "Q10", "M15",
];

fn marker_scenes(game: GameType) -> &'static [&'static str] {
    match game {
        GameType::PAL3 => &PAL3_MARKER_SCENES,
        GameType::PAL3A => &PAL3A_MARKER_SCENES,
        _ => &[],
    }
}

const SPIRIT_DIRECTIONS: [&str; 4] = ["lu", "ld", "ru", "rd"];

fn marker_center(game: GameType, id: usize) -> [i32; 2] {
    let [x, y, w, h] = elements(game)[id].rect;
    [x + w - w / 2, y + h - h / 2]
}

fn spirit_anchor(game: GameType, center: [i32; 2]) -> [i32; 2] {
    if game == GameType::PAL3A {
        // 0x44ed12 and 0x44eeff center the 64x64 Spirit on the marker.
        center.map(|p| p - 32)
    } else {
        center
    }
}

fn spirit_image_path(direction: &str, frame: usize) -> String {
    format!("/basedata/basedata/ui/bigmap/spirit_{direction}{frame}.tga")
}

#[derive(Default)]
struct SpiritAnimation {
    direction: usize,
    frame: usize,
    frame_time: f32,
}

impl SpiritAnimation {
    fn start_travel(&mut self, origin: [i32; 2], target: [i32; 2]) {
        let direction = match target[0].cmp(&origin[0]) {
            std::cmp::Ordering::Less => usize::from(target[1] > origin[1]),
            std::cmp::Ordering::Equal => return,
            std::cmp::Ordering::Greater => 2 + usize::from(target[1] > origin[1]),
        };
        *self = Self {
            direction,
            ..Self::default()
        };
    }

    fn land(&mut self) {
        // The low bit selects the downward sequence; retain the horizontal facing.
        *self = Self {
            direction: self.direction & !1,
            ..Self::default()
        };
    }

    fn advance(&mut self, delta: f32) {
        self.frame_time += delta;
        if self.frame_time > 0.2 {
            self.frame_time = 0.;
            self.frame ^= 1;
        }
    }
}

struct SpiritTravel {
    marker: i32,
    position: [f32; 2],
    target: [i32; 2],
}

impl SpiritTravel {
    fn new(origin: [i32; 2], marker: i32, target: [i32; 2]) -> Self {
        Self {
            marker,
            position: origin.map(|p| p as f32),
            target,
        }
    }

    fn pixels(&self) -> [i32; 2] {
        self.position.map(|p| p as i32)
    }

    fn advance(&mut self, delta: f32) -> bool {
        let step = 120. * delta;
        // PAL3 0x449fe0 compares integer positions but keeps a float accumulator per axis.
        for (position, target) in self.position.iter_mut().zip(self.target) {
            match (*position as i32).cmp(&target) {
                std::cmp::Ordering::Less => *position = (*position + step).min(target as f32),
                std::cmp::Ordering::Equal => {}
                std::cmp::Ordering::Greater => *position = (*position - step).max(target as f32),
            }
        }
        self.pixels() == self.target
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerPrompt {
    Confirm(i32),
    Unavailable,
}

impl MarkerPrompt {
    fn text(self, language: &str, name: &str) -> anyhow::Result<String> {
        let (prefix, suffix) = match self {
            Self::Confirm(_) => ("Lang354", "Lang355"),
            Self::Unavailable => ("Lang381", "Lang382"),
        };
        let entry = |key| {
            language_entry(language, key)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| anyhow::anyhow!("Missing PAL3 world-map {key}"))
        };
        Ok(format!("{}{name}{}", entry(prefix)?, entry(suffix)?))
    }

    fn load_text(
        self,
        game: GameType,
        id: i32,
        names: &SceneNames,
        vfs: &mini_fs::MiniFs,
    ) -> anyhow::Result<String> {
        let scene = marker_scenes(game)
            .get(id as usize)
            .ok_or_else(|| anyhow::anyhow!("Invalid world-map marker {id}"))?;
        let name = names
            .lookup(scene, "default")
            .ok_or_else(|| anyhow::anyhow!("Missing world-map name for {scene}"))?;
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("Cannot read PAL3 AssisLang.lang: {error}"))?;
        self.text(&language, name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerAnswer {
    Yes,
    No,
    Acknowledge,
}

struct MarkerDialog {
    prompt: MarkerPrompt,
    text: String,
    opened_at: f64,
}

impl MarkerDialog {
    fn accepts_input(&self, now: f64) -> bool {
        now > self.opened_at + 0.6
    }

    fn draw(&self, ui: &UiManager, game: GameType) -> Option<MarkerAnswer> {
        use radiance::ui::{ImmediateWindowOptions, UiKey as Key, UiMouseButton as MouseButton};

        let [w, h] = ui.frame_input().viewport.size;
        let ready = self.accepts_input(ui.time());
        let key = |key| ui.is_key_pressed_no_repeat(key);
        ui.with_immediate_window(
            "##pal3-world-map-marker",
            ImmediateWindowOptions {
                position: Some([w * 0.5, h * 0.5]),
                pivot: Some([0.5, 0.5]),
                title_bar: false,
                movable: false,
                focused: true,
                auto_resize: true,
                save_settings: false,
                ..Default::default()
            },
            |imm| {
                imm.text(&self.text);
                match self.prompt {
                    MarkerPrompt::Confirm(_) => imm.with_disabled(!ready, || {
                        let yes = imm.button("yes", "是");
                        imm.same_line();
                        let no = imm.button("no", "否");
                        if ready
                            && (yes
                                || key(Key::Enter)
                                || (game == GameType::PAL3A && key(Key::Space)))
                        {
                            Some(MarkerAnswer::Yes)
                        } else if ready && (no || key(Key::Escape)) {
                            Some(MarkerAnswer::No)
                        } else {
                            None
                        }
                    }),
                    MarkerPrompt::Unavailable => (ready
                        && (ui.is_mouse_clicked(MouseButton::Left)
                            || [
                                Key::Enter,
                                Key::Escape,
                                Key::Space,
                                Key::Tab,
                                Key::UpArrow,
                                Key::DownArrow,
                                Key::LeftArrow,
                                Key::RightArrow,
                            ]
                            .into_iter()
                            .any(key)
                            || (game == GameType::PAL3A
                                && (ui.is_mouse_clicked(MouseButton::Right)
                                    // Default logical bindings in the PAL3A input table.
                                    || [
                                        Key::A,
                                        Key::D,
                                        Key::E,
                                        Key::F,
                                        Key::K,
                                        Key::M,
                                        Key::Alpha1,
                                        Key::Alpha2,
                                        Key::Alpha3,
                                        Key::Alpha4,
                                        Key::Alpha5,
                                        Key::Alpha6,
                                        Key::Alpha7,
                                        Key::Alpha8,
                                        Key::Alpha9,
                                        Key::F1,
                                        Key::F2,
                                        Key::F3,
                                        Key::F8,
                                    ]
                                    .into_iter()
                                    .any(key)))))
                    .then_some(MarkerAnswer::Acknowledge),
                }
            },
        )
        .flatten()
    }
}

pub(super) struct WorldMapState {
    pub(super) sce: Rc<SceFile>,
    destinations: Vec<Destination>,
    pending: Option<WorldMapChoice>,
    pressed_marker: Option<i32>,
    marker_dialog: Option<MarkerDialog>,
    spirit_rest_position: [i32; 2],
    spirit_animation: SpiritAnimation,
    spirit_travel: Option<SpiritTravel>,
    spirit_frames: [[Option<ComRc<ISprite>>; 2]; 4],
    scroll: [f32; 2],
    uploader: Option<SpriteUploader>,
    artwork: Option<ComRc<ISprite>>,
    element_sprites: Vec<(i32, ComRc<ISprite>)>,
    checked: bool,
    game: GameType,
}

impl WorldMapState {
    pub(super) fn new(sce: SceFile, game: GameType) -> Self {
        let mut destinations = Vec::new();
        let routes = 100..100 + elements(game).len() as u32;
        for header in &sce.proc_headers {
            if !routes.contains(&header.id) {
                continue;
            }
            if !sce
                .procs
                .get(&header.id)
                .is_some_and(|proc| !proc.inst.is_empty())
            {
                continue;
            }
            let name = header
                .name
                .strip_prefix("从大地图进入")
                .unwrap_or(&header.name);
            destinations.push(Destination {
                id: (header.id - 100) as i32,
                proc: header.id,
                name: name.to_string(),
            });
        }
        destinations.sort_by_key(|destination| destination.id);
        Self {
            sce: Rc::new(sce),
            destinations,
            pending: None,
            pressed_marker: None,
            marker_dialog: None,
            spirit_rest_position: [0; 2],
            spirit_animation: SpiritAnimation::default(),
            spirit_travel: None,
            spirit_frames: Default::default(),
            scroll: [0.; 2],
            uploader: None,
            artwork: None,
            element_sprites: Vec::new(),
            checked: false,
            game,
        }
    }

    pub(super) fn set_uploader(&mut self, uploader: SpriteUploader) {
        self.uploader = Some(uploader);
        self.artwork = None;
        self.pressed_marker = None;
        self.element_sprites.clear();
        self.spirit_frames = Default::default();
        self.checked = false;
    }

    pub(super) fn set_current_scene(&mut self, scene: Option<&str>) {
        if let Some(scene) = scene
            && let Some(id) = marker_scenes(self.game)
                .iter()
                .position(|key| key.eq_ignore_ascii_case(scene))
        {
            self.spirit_rest_position = spirit_anchor(self.game, marker_center(self.game, id));
            if self.game == GameType::PAL3 {
                let [x, y, w, h] = PAL3_ELEMENTS[id].rect;
                self.scroll = [
                    (x + w) as f32 - PAL3_VIEW_SIZE[0],
                    (y + h) as f32 - PAL3_VIEW_SIZE[1],
                ]
                .map(|p| p.max(0.));
            }
        }
    }

    fn pal3_view(&self, [w, h]: [f32; 2]) -> Option<MapView> {
        Some(MapView {
            screen: fit_artwork([if w >= 760. { w - 370. } else { w }, h], PAL3_VIEW_SIZE)?,
            origin: self.scroll.map(f32::trunc),
            size: PAL3_VIEW_SIZE,
        })
    }

    fn scroll_at(&mut self, viewport: [f32; 2], mouse: [f32; 2], delta: f32) {
        if self.game != GameType::PAL3
            || self.marker_dialog.is_some()
            || self.spirit_travel.is_some()
            || !delta.is_finite()
            || delta <= 0.
        {
            return;
        }
        let Some(direction) = self
            .pal3_view(viewport)
            .and_then(|view| view.edge_direction(mouse))
        else {
            return;
        };
        // Retail rejects a step that reaches or crosses a bound, but can keep the other axis.
        for axis in 0..2 {
            let next = self.scroll[axis] + direction[axis] * (240. * delta);
            if next > 0. && next < PAL3_MAP_SIZE[axis] - PAL3_VIEW_SIZE[axis] {
                self.scroll[axis] = next;
            }
        }
    }

    pub(super) fn prepare_artwork(&mut self, assets: &AssetManager) {
        if !self.checked
            && let Some(uploader) = &self.uploader
        {
            self.checked = true;
            self.artwork = load_artwork(assets.vfs(), assets.game()).and_then(|image| {
                let (width, height) = image.dimensions();
                uploader.upload(image.into_raw(), width, height)
            });
            for (id, element) in elements(self.game).iter().enumerate() {
                let path = format!("/basedata/basedata/ui/bigmap/element/{}.tga", element.asset);
                match load_image(assets.vfs(), &path) {
                    Ok(image) => {
                        let (width, height) = image.dimensions();
                        if let Some(sprite) = uploader.upload(image.into_raw(), width, height) {
                            self.element_sprites.push((id as i32, sprite));
                        }
                    }
                    Err(error)
                        if error
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        log::debug!("PAL3-family world-map element {path} unavailable");
                    }
                    Err(error) => {
                        log::warn!("Cannot load PAL3-family world-map element {path}: {error:#}")
                    }
                }
            }
            if self.game.is_pal3_family() {
                self.spirit_frames = SPIRIT_DIRECTIONS.map(|direction| {
                    std::array::from_fn(|frame| {
                        let path = spirit_image_path(direction, frame);
                        match load_image(assets.vfs(), &path) {
                            Ok(image) => {
                                let (width, height) = image.dimensions();
                                let sprite = uploader.upload(image.into_raw(), width, height);
                                if sprite.is_none() {
                                    log::warn!("Cannot upload PAL3-family world-map Spirit frame {path}");
                                }
                                sprite
                            }
                            Err(error) => {
                                log::warn!(
                                    "Cannot load PAL3-family world-map Spirit frame {path}: {error:#}"
                                );
                                None
                            }
                        }
                    })
                });
            }
        }
    }

    pub(super) fn render_artwork(&self, ui: &UiManager, option: &impl Fn(i32) -> Option<i32>) {
        let Some(sprite) = &self.artwork else { return };
        ui.with_ui_host(|host| {
            let canvas = [sprite.width() as f32, sprite.height() as f32];
            let (view, dpi) = if self.game == GameType::PAL3 {
                let Some(view) = self.pal3_view(ui.frame_input().viewport.size) else {
                    return;
                };
                let dpi = ui.dpi_scale();
                (view, if dpi > 0. { dpi } else { 1. })
            } else {
                let viewport = [host.display_size_x() as f32, host.display_size_y() as f32];
                let Some(screen) = artwork_rect(viewport, canvas) else {
                    return;
                };
                (
                    MapView {
                        screen,
                        origin: [0.; 2],
                        size: canvas,
                    },
                    1.,
                )
            };
            view.draw(host, sprite, [0., 0., canvas[0], canvas[1]], dpi);
            for (id, sprite) in &self.element_sprites {
                if !marker_visible(option(*id)) {
                    continue;
                }
                let Some(element) = elements(self.game).get(*id as usize) else {
                    continue;
                };
                view.draw(host, sprite, element.rect.map(|p| p as f32), dpi);
            }
            if let Some(sprite) =
                &self.spirit_frames[self.spirit_animation.direction][self.spirit_animation.frame]
            {
                let [px, py] = self.spirit_pixels().map(|p| p as f32);
                view.draw(host, sprite, [px, py, 64., 64.], dpi);
            }
        });
    }

    pub(super) fn choose(
        &mut self,
        selection: &str,
        option: impl Fn(i32) -> Option<i32>,
    ) -> Result<(), String> {
        if selection.eq_ignore_ascii_case("cancel") || selection.eq_ignore_ascii_case("exit") {
            self.pending = Some(WorldMapChoice::Cancel);
            return Ok(());
        }
        let destination = self.destinations.iter().find(|destination| {
            destination.name.eq_ignore_ascii_case(selection)
                || destination.id.to_string() == selection
                || destination.proc.to_string() == selection
        });
        let Some(destination) = destination else {
            return Err(format!("unknown PAL3 world-map destination {selection}"));
        };
        if Access::from_option(option(destination.id)) != Access::Travel {
            return Err(format!(
                "PAL3 world-map destination {selection} is not enabled"
            ));
        }
        self.pending = Some(WorldMapChoice::Destination(destination.proc));
        Ok(())
    }

    fn take_pending(&mut self, option: &impl Fn(i32) -> Option<i32>) -> Option<WorldMapChoice> {
        let choice = self.pending.take()?;
        if let WorldMapChoice::Destination(proc) = choice
            && !self.destinations.iter().any(|destination| {
                destination.proc == proc
                    && Access::from_option(option(destination.id)) == Access::Travel
            })
        {
            log::warn!("PAL3-family world-map destination {proc} is no longer enabled");
            return None;
        }
        Some(choice)
    }

    fn travel_proc(&self, id: i32, option: Option<i32>) -> Option<u32> {
        if Access::from_option(option) != Access::Travel {
            return None;
        }
        self.destinations
            .iter()
            .find(|destination| destination.id == id)
            .map(|destination| destination.proc)
    }

    fn marker_prompt(&self, id: i32, option: Option<i32>) -> Option<MarkerPrompt> {
        if marker_scenes(self.game).get(id as usize).is_none() {
            return None;
        }
        match Access::from_option(option) {
            Access::ViewOnly => Some(MarkerPrompt::Unavailable),
            Access::Travel if self.travel_proc(id, option).is_some() => {
                Some(MarkerPrompt::Confirm(id))
            }
            _ => None,
        }
    }

    fn open_marker_dialog(
        &mut self,
        id: i32,
        option: Option<i32>,
        now: f64,
        assets: &AssetManager,
    ) {
        let Some(prompt) = self.marker_prompt(id, option) else {
            return;
        };
        match prompt.load_text(self.game, id, &assets.scene_names(), assets.vfs()) {
            Ok(text) => {
                self.marker_dialog = Some(MarkerDialog {
                    prompt,
                    text,
                    opened_at: now,
                });
            }
            Err(error) => log::warn!("Cannot show PAL3-family world-map dialog: {error:#}"),
        }
    }

    fn answer_marker(
        &mut self,
        answer: MarkerAnswer,
        now: f64,
        option: &impl Fn(i32) -> Option<i32>,
    ) -> Option<WorldMapChoice> {
        let dialog = self.marker_dialog.as_ref()?;
        if !dialog.accepts_input(now) {
            return None;
        }
        let choice = match (dialog.prompt, answer) {
            (MarkerPrompt::Confirm(id), MarkerAnswer::Yes) => {
                if self.travel_proc(id, option(id)).is_some() {
                    let center = marker_center(self.game, id as usize);
                    let target = spirit_anchor(self.game, center);
                    self.spirit_animation
                        .start_travel(self.spirit_rest_position, center);
                    self.spirit_travel =
                        Some(SpiritTravel::new(self.spirit_rest_position, id, target));
                } else {
                    log::warn!("PAL3-family world-map marker {id} is no longer travelable");
                }
                Some(WorldMapChoice::ConfirmationAnswered)
            }
            (MarkerPrompt::Confirm(_), MarkerAnswer::No) => {
                Some(WorldMapChoice::ConfirmationAnswered)
            }
            (MarkerPrompt::Unavailable, MarkerAnswer::Acknowledge) => None,
            _ => return None,
        };
        self.marker_dialog = None;
        choice
    }

    fn spirit_pixels(&self) -> [i32; 2] {
        self.spirit_travel
            .as_ref()
            .map_or(self.spirit_rest_position, SpiritTravel::pixels)
    }

    pub(super) fn advance_spirit(
        &mut self,
        delta: f32,
        option: &impl Fn(i32) -> Option<i32>,
    ) -> Option<u32> {
        if self.game.is_pal3_family() {
            let delta = if delta.is_finite() { delta.max(0.) } else { 0. };
            if let Some(travel) = &mut self.spirit_travel
                && travel.advance(delta)
            {
                let id = travel.marker;
                self.spirit_rest_position = travel.target;
                self.spirit_travel = None;
                self.spirit_animation.land();
                let proc = self.travel_proc(id, option(id));
                if proc.is_none() {
                    log::warn!(
                        "PAL3-family world-map marker {id} is no longer travelable on arrival"
                    );
                }
                return proc;
            }
            self.spirit_animation.advance(delta);
        }
        None
    }

    pub(super) fn advance(
        &mut self,
        ui: &UiManager,
        assets: &AssetManager,
        delta: f32,
        option: impl Fn(i32) -> Option<i32>,
    ) -> Option<WorldMapChoice> {
        if let Some(choice) = self.take_pending(&option) {
            self.pressed_marker = None;
            return Some(choice);
        }
        let mut choice = None;
        let frame_input = ui.frame_input();
        let size = frame_input.viewport.size;
        let x = if size[0] >= 760. {
            size[0] - 370.
        } else {
            ((size[0] - 360.).max(0.)) * 0.5
        };
        let y = ((size[1] - 420.).max(0.)) * 0.5;
        let mouse = [frame_input.pointer.x, frame_input.pointer.y];
        let over_list =
            mouse[0] >= x && mouse[0] < x + 360. && mouse[1] >= y && mouse[1] < y + 420.;
        let left = radiance::ui::UiMouseButton::Left;
        if self.marker_dialog.is_none()
            && self.spirit_travel.is_none()
            && !ui.app_focus_lost()
            && !over_list
            && let Some(sprite) = &self.artwork
        {
            let canvas = [sprite.width() as f32, sprite.height() as f32];
            // PAL3 moves the tiles and marker rectangles before the marker widgets sample input.
            self.scroll_at(size, mouse, delta);
            let visible = |id| marker_visible(option(id));
            let hit = if self.game == GameType::PAL3 {
                self.pal3_view(size)
                    .and_then(|view| hit_map_point(self.game, view.map_point(mouse)?, visible))
            } else {
                artwork_rect(size, canvas)
                    .and_then(|rect| hit_element(self.game, rect, canvas, mouse, visible))
            };
            if ui.is_mouse_clicked(left) {
                self.pressed_marker = hit;
            } else if ui.is_mouse_released(left) {
                if let Some(id) = self.pressed_marker.take()
                    && hit == Some(id)
                {
                    self.open_marker_dialog(id, option(id), ui.time(), assets);
                }
            } else if !ui.is_mouse_down(left)
                || self
                    .pressed_marker
                    .is_some_and(|id| !visible(id) || hit.is_some_and(|front| front > id))
            {
                self.pressed_marker = None;
            }
        } else {
            self.pressed_marker = None;
        }
        let mut selected = None;
        ui.with_immediate_window(
            "大地图",
            radiance::ui::ImmediateWindowOptions {
                position: Some([x, y]),
                size: Some([360., 420.]),
                ..Default::default()
            },
            |imm| {
                imm.with_disabled(
                    self.marker_dialog.is_some() || self.spirit_travel.is_some(),
                    || {
                        let mut available = false;
                        for destination in &self.destinations {
                            let access = Access::from_option(option(destination.id));
                            if access == Access::Hidden {
                                continue;
                            }
                            let can_travel = access == Access::Travel;
                            available |= can_travel;
                            if imm
                                .button(&format!("world-map-{}", destination.id), &destination.name)
                            {
                                selected = Some(destination.id);
                            }
                        }
                        if !available {
                            imm.text("暂无可用地点");
                        }
                        if imm.button("world-map-cancel", "返回") {
                            choice = Some(WorldMapChoice::Cancel);
                        }
                    },
                );
            },
        );
        if let Some(id) = selected {
            self.open_marker_dialog(id, option(id), ui.time(), assets);
        }
        if let Some(dialog) = &self.marker_dialog {
            return dialog
                .draw(ui, self.game)
                .and_then(|answer| self.answer_marker(answer, ui.time(), &option));
        }
        choice
    }
}

fn marker_visible(option: Option<i32>) -> bool {
    Access::from_option(option) != Access::Hidden
}

fn load_image(vfs: &mini_fs::MiniFs, path: &str) -> anyhow::Result<image::RgbaImage> {
    let bytes = vfs.read_to_end(path)?;
    let image = image::load_from_memory(&bytes)
        .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))?;
    Ok(image.to_rgba8())
}

fn load_artwork(vfs: &mini_fs::MiniFs, game: GameType) -> Option<image::RgbaImage> {
    let result = match game {
        GameType::PAL3 => (|| -> anyhow::Result<image::RgbaImage> {
            let mut image = image::RgbaImage::new(PAL3_MAP_SIZE[0] as u32, PAL3_MAP_SIZE[1] as u32);
            for index in 0..24 {
                let path = format!("/basedata/basedata/ui/bigmap/map/bigmap{index}.tga");
                let tile = load_image(vfs, &path)?;
                anyhow::ensure!(
                    tile.width() == 256 && tile.height() == 256,
                    "invalid world-map tile {index}"
                );
                image::imageops::replace(&mut image, &tile, (index % 6) * 256, (index / 6) * 256);
            }
            Ok(image)
        })(),
        GameType::PAL3A => load_image(vfs, "/basedata/basedata/ui/bigmap/map/dadituditu-d.tga")
            .or_else(|_| load_image(vfs, "/basedata/basedata/ui/bigmap/map/dadituditu-x.tga")),
        _ => return None,
    };
    match result {
        Ok(image) => Some(image),
        Err(error) => {
            log::warn!("Cannot load PAL3-family world-map artwork: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};
    use std::collections::HashMap;

    fn file() -> SceFile {
        let headers = [
            (100, "从大地图进入唐家堡"),
            (101, "empty"),
            (102, "从大地图进入蜀山"),
        ];
        SceFile {
            proc_num: headers.len() as u16,
            proc_headers: headers
                .iter()
                .map(|(id, name)| SceProcHeader {
                    id: *id,
                    offset: 0,
                    name: (*name).into(),
                })
                .collect(),
            procs: HashMap::from(headers.map(|(id, name)| {
                (
                    id,
                    SceProc {
                        id,
                        name: name.into(),
                        local_vars: vec![],
                        inst: if id == 101 { vec![] } else { vec![1] },
                    },
                )
            })),
        }
    }

    #[test]
    fn world_map_filters_empty_native_procs_and_accepts_id_name_or_cancel() {
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        assert_eq!(map.destinations.len(), 2);
        assert!(map.choose("101", |_| Some(2)).is_err());
        assert!(map.choose("2", |_| Some(0)).is_err());
        assert!(map.choose("蜀山", |id| (id == 2).then_some(2)).is_ok());
        assert_eq!(map.take_pending(&|_| Some(1)), None);
        assert!(map.choose("100", |_| Some(2)).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Destination(100)));
        assert!(map.choose("cancel", |_| None).is_ok());
        assert_eq!(map.take_pending(&|_| None), Some(WorldMapChoice::Cancel));
    }

    #[test]
    fn pal3_marker_confirmation_requires_yes_after_the_guard_and_rechecks_travel() {
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        assert_eq!(map.marker_prompt(0, None), None);
        assert_eq!(map.marker_prompt(0, Some(0)), None);
        assert_eq!(map.marker_prompt(1, Some(2)), None, "empty route");
        let prompt = map.marker_prompt(0, Some(2)).unwrap();
        let dialog = || MarkerDialog {
            prompt,
            text: String::new(),
            opened_at: 4.0,
        };
        let enabled = |_| Some(2);
        map.marker_dialog = Some(dialog());
        assert_eq!(map.answer_marker(MarkerAnswer::Yes, 4.6, &enabled), None);
        assert!(map.marker_dialog.is_some());
        assert_eq!(
            map.answer_marker(MarkerAnswer::No, 4.601, &enabled),
            Some(WorldMapChoice::ConfirmationAnswered)
        );
        assert!(map.marker_dialog.is_none());
        assert!(map.spirit_travel.is_none());

        map.marker_dialog = Some(dialog());
        assert_eq!(
            map.answer_marker(MarkerAnswer::Yes, 4.601, &|_| Some(1)),
            Some(WorldMapChoice::ConfirmationAnswered)
        );
        assert!(map.spirit_travel.is_none());

        for arrival_option in [Some(1), Some(2)] {
            map.set_current_scene(Some("m01"));
            map.marker_dialog = Some(dialog());
            assert_eq!(
                map.answer_marker(MarkerAnswer::Yes, 4.601, &enabled),
                Some(WorldMapChoice::ConfirmationAnswered)
            );
            assert_eq!(map.spirit_travel.as_ref().unwrap().pixels(), [742, 472]);
            assert_eq!(map.answer_marker(MarkerAnswer::Yes, 5.0, &enabled), None);
            assert_eq!(map.advance_spirit(4.5, &enabled), None);
            assert_eq!(
                map.advance_spirit(0.25, &|_| arrival_option),
                (arrival_option == Some(2)).then_some(100),
            );
            assert!(map.spirit_travel.is_none());
            assert_eq!(map.advance_spirit(1., &enabled), None);
        }
    }

    #[test]
    fn pal3_world_map_spirit_matches_retail_pixel_steps() {
        let target = marker_center(GameType::PAL3, 3);
        let mut travel = SpiritTravel::new(marker_center(GameType::PAL3, 0), 3, target);
        assert_eq!(travel.pixels(), [180, 509]);
        assert!(!travel.advance(0.125));
        assert_eq!(travel.pixels(), [195, 494]);
        assert!(!travel.advance(0.25));
        assert_eq!(travel.pixels(), [225, 472]);
        assert!(!travel.advance(4.));
        assert_eq!(travel.pixels(), [705, 472]);
        assert!(!travel.advance(0.25));
        assert_eq!(travel.pixels(), [735, 472]);
        assert!(travel.advance(0.059));
        assert_eq!(travel.pixels(), [742, 472]);

        let mut travel = SpiritTravel::new([181, 509], 0, marker_center(GameType::PAL3, 0));
        assert!(travel.advance(0.005), "retail compares truncated pixels");
        assert_eq!(travel.pixels(), [180, 509]);
    }

    #[test]
    fn pal3_world_map_edge_scroll_matches_retail_bands_speed_and_bounds() {
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        let viewport = [1170., 600.];
        for (mouse, start, delta, expected) in [
            ([1., 300.], [300., 200.], 0.1, [300., 200.]),
            ([798., 300.], [300., 200.], 0.1, [300., 200.]),
            ([800., 300.], [300., 200.], 0.1, [300., 200.]), // Outside host crop.
            ([799., 300.], [300., 200.], 0.05, [312., 200.]),
            ([0., 199.], [300., 200.], 0.1, [276., 176.]),
            ([0., 200.], [300., 200.], 0.1, [276., 200.]),
            ([0., 400.], [300., 200.], 0.1, [276., 224.]),
            ([265., 0.], [300., 200.], 0.1, [276., 176.]),
            ([266., 0.], [300., 200.], 0.1, [300., 176.]),
            ([531., 0.], [300., 200.], 0.1, [300., 176.]),
            ([532., 0.], [300., 200.], 0.1, [324., 176.]),
            ([799., 599.], [300., 200.], 0.1, [324., 224.]),
            ([0., 300.], [24., 200.], 0.1, [24., 200.]),
            ([799., 300.], [712., 200.], 0.1, [712., 200.]),
            ([799., 599.], [720., 200.], 0.1, [720., 224.]),
            ([799., 0.], [300., 24.], 0.1, [324., 24.]),
            ([400., 599.], [300., 400.], 0.1, [300., 400.]),
        ] {
            map.scroll = start;
            map.scroll_at(viewport, mouse, delta);
            assert_eq!(map.scroll, expected, "mouse={mouse:?}, offset={start:?}");
        }

        map.scroll = [300., 200.];
        map.scroll_at([770., 300.], [399., 150.], 0.1);
        assert_eq!(
            map.scroll,
            [324., 200.],
            "scaled-down edge remains reachable"
        );
    }

    #[test]
    fn pal3_world_map_crop_shares_coordinates_and_locks_scroll_during_modal_and_flight() {
        let viewport = [1170., 600.];
        let mouse = [799., 300.];
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        map.set_current_scene(Some("q16"));
        assert_eq!(map.scroll, [558., 79.]);
        let view = map.pal3_view(viewport).unwrap();
        let point = view.map_point([736., 544.]).unwrap();
        assert_eq!(point, [1294., 623.]);
        assert_eq!(hit_map_point(GameType::PAL3, point, |_| true), Some(1));
        assert_eq!(
            view.clip_sprite([1342., 663., 64., 64.]),
            Some(([784., 584., 800., 600.], [0., 0., 0.25, 0.25]))
        );
        assert_eq!(view.clip_sprite([0., 0., 64., 64.]), None);
        map.scroll_at(viewport, mouse, 0.1);
        assert_eq!(map.scroll, [582., 79.]);
        assert_eq!(map.spirit_pixels(), [1294, 623]);

        map.marker_dialog = Some(MarkerDialog {
            prompt: MarkerPrompt::Confirm(2),
            text: String::new(),
            opened_at: 0.,
        });
        map.scroll_at(viewport, mouse, 0.1);
        assert_eq!(map.scroll, [582., 79.]);
        map.answer_marker(MarkerAnswer::Yes, 0.7, &|_| Some(2));
        map.scroll_at(viewport, mouse, 0.1);
        assert_eq!(map.scroll, [582., 79.]);
        assert!(map.spirit_travel.is_some());
        assert_eq!(map.advance_spirit(0.125, &|_| Some(2)), None);
        assert_eq!(map.spirit_pixels(), [1279, 632]);

        let mut pal3a = WorldMapState::new(file(), GameType::PAL3A);
        pal3a.scroll_at(viewport, mouse, 0.1);
        assert_eq!(pal3a.scroll, [0.; 2]);
    }

    #[test]
    fn pal3_world_map_idle_spirit_keeps_animating_behind_marker_dialogs() {
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        assert_eq!(map.spirit_pixels(), [0, 0]);
        map.set_current_scene(Some("q07"));
        assert_eq!(map.spirit_pixels(), [180, 509]);
        assert_eq!(SPIRIT_DIRECTIONS[map.spirit_animation.direction], "lu");
        let enabled = |_| Some(2);
        assert_eq!(map.advance_spirit(0.2, &enabled), None);
        assert_eq!(map.spirit_animation.frame, 0);

        map.marker_dialog = Some(MarkerDialog {
            prompt: MarkerPrompt::Confirm(2),
            text: String::new(),
            opened_at: 0.,
        });
        assert_eq!(map.advance_spirit(0.016, &enabled), None);
        assert_eq!(map.spirit_animation.frame, 1);
        assert!(map.marker_dialog.is_some());
        assert_eq!(
            map.answer_marker(MarkerAnswer::No, 0.7, &enabled),
            Some(WorldMapChoice::ConfirmationAnswered)
        );
        assert_eq!(map.advance_spirit(0.19, &enabled), None);
        assert_eq!(map.spirit_animation.frame, 1);
        assert_eq!(map.advance_spirit(0.4, &enabled), None);
        assert_eq!(map.spirit_animation.frame, 0);
        assert_eq!(map.spirit_animation.frame_time, 0.);
        assert_eq!(map.spirit_pixels(), [180, 509]);
    }

    #[test]
    fn pal3_world_map_spirit_resets_on_horizontal_departure_and_landing_only() {
        let mut map = WorldMapState::new(file(), GameType::PAL3);
        let option = |_| Some(2);
        let dialog = || MarkerDialog {
            prompt: MarkerPrompt::Confirm(2),
            text: String::new(),
            opened_at: 0.,
        };
        map.set_current_scene(Some("Q07"));
        map.advance_spirit(0.21, &option);
        map.advance_spirit(0.1, &option);
        map.marker_dialog = Some(dialog());
        map.answer_marker(MarkerAnswer::Yes, 0.7, &option);
        assert_eq!(SPIRIT_DIRECTIONS[map.spirit_animation.direction], "rd");
        assert_eq!(map.spirit_animation.frame, 0);
        assert_eq!(map.spirit_animation.frame_time, 0.);
        assert_eq!(map.advance_spirit(10., &|_| Some(1)), None);
        assert_eq!(map.spirit_pixels(), [939, 632]);
        assert_eq!(SPIRIT_DIRECTIONS[map.spirit_animation.direction], "ru");
        assert_eq!(map.spirit_animation.frame, 0);
        assert_eq!(map.spirit_animation.frame_time, 0.);

        map.spirit_rest_position = [939, 509];
        map.advance_spirit(0.21, &option);
        map.advance_spirit(0.1, &option);
        map.marker_dialog = Some(dialog());
        map.answer_marker(MarkerAnswer::Yes, 0.7, &option);
        assert_eq!(SPIRIT_DIRECTIONS[map.spirit_animation.direction], "ru");
        assert_eq!(map.spirit_animation.frame, 1);
        assert_eq!(map.spirit_animation.frame_time, 0.1);
        assert_eq!(map.advance_spirit(0.125, &option), None);
        assert_eq!(map.spirit_pixels(), [939, 524]);
        assert_eq!(map.spirit_animation.frame, 0);
        assert_eq!(map.advance_spirit(1., &option), Some(102));
    }

    #[test]
    fn view_only_markers_dismiss_silently_without_travel_in_both_titles() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let mut map = WorldMapState::new(file(), game);
            let view_only = |_| Some(1);
            let prompt = map.marker_prompt(0, view_only(0)).unwrap();
            assert_eq!(prompt, MarkerPrompt::Unavailable);
            map.marker_dialog = Some(MarkerDialog {
                prompt,
                text: String::new(),
                opened_at: 0.0,
            });
            assert_eq!(
                map.answer_marker(MarkerAnswer::Acknowledge, 0.6, &view_only),
                None
            );
            assert!(map.marker_dialog.is_some());
            assert_eq!(
                map.answer_marker(MarkerAnswer::Acknowledge, 0.601, &view_only),
                None
            );
            assert!(map.marker_dialog.is_none());
            assert!(map.spirit_travel.is_none());
        }
    }

    #[test]
    fn pal3a_travel_starts_only_after_yes_and_dispatches_once_on_arrival() {
        let mut map = WorldMapState::new(file(), GameType::PAL3A);
        let enabled = |_| Some(2);
        assert_eq!(map.marker_prompt(0, Some(0)), None);
        assert_eq!(map.marker_prompt(1, Some(2)), None, "empty route");
        map.set_current_scene(Some("Q01"));
        assert_eq!(map.spirit_pixels(), [386, 507]);
        let prompt = map.marker_prompt(2, enabled(2)).unwrap();
        let dialog = || MarkerDialog {
            prompt,
            text: String::new(),
            opened_at: 4.,
        };
        map.marker_dialog = Some(dialog());
        assert_eq!(map.answer_marker(MarkerAnswer::Yes, 4.6, &enabled), None);
        assert_eq!(map.advance_spirit(10., &enabled), None);
        assert_eq!(
            map.answer_marker(MarkerAnswer::No, 4.601, &enabled),
            Some(WorldMapChoice::ConfirmationAnswered)
        );
        assert!(map.spirit_travel.is_none());
        assert_eq!(map.spirit_pixels(), [386, 507]);
        for arrival_option in [Some(1), Some(2)] {
            map.set_current_scene(Some("Q01"));
            map.marker_dialog = Some(dialog());
            assert_eq!(
                map.answer_marker(MarkerAnswer::Yes, 4.601, &enabled),
                Some(WorldMapChoice::ConfirmationAnswered)
            );
            assert_eq!(map.advance_spirit(0.125, &enabled), None);
            assert_eq!(map.spirit_pixels(), [371, 492]);
            assert_eq!(map.advance_spirit(2.24, &enabled), None);
            assert_eq!(map.spirit_pixels(), [285, 223]);
            assert_eq!(
                map.advance_spirit(0.02, &|_| arrival_option),
                (arrival_option == Some(2)).then_some(102)
            );
            assert_eq!(map.advance_spirit(1., &enabled), None);
        }
    }

    #[test]
    fn marker_dialog_keyboard_and_mouse_inputs_follow_the_native_styles() {
        let ui_mgr = crate::test_imgui::ui_manager();
        let frame = |game, prompt, key, button, expected| {
            ui_mgr.with_io(|io| {
                io.add_mouse_pos_event([10., 10.]);
                for candidate in [imgui::Key::Enter, imgui::Key::Escape, imgui::Key::Space] {
                    io.add_key_event(candidate, key == Some(candidate));
                }
                for candidate in [imgui::MouseButton::Left, imgui::MouseButton::Right] {
                    io.add_mouse_button_event(candidate, button == Some(candidate));
                }
            });
            let answer = ui_mgr.frame(0.016, |ui| {
                MarkerDialog {
                    prompt,
                    text: "Marker".into(),
                    opened_at: -1.0,
                }
                .draw(ui, game)
            });
            assert_eq!(answer, expected);
        };
        let confirm = MarkerPrompt::Confirm(3);
        frame(GameType::PAL3, confirm, Some(imgui::Key::Space), None, None);
        frame(
            GameType::PAL3,
            confirm,
            Some(imgui::Key::Escape),
            None,
            Some(MarkerAnswer::No),
        );
        frame(
            GameType::PAL3,
            confirm,
            Some(imgui::Key::Enter),
            None,
            Some(MarkerAnswer::Yes),
        );
        let notice = MarkerPrompt::Unavailable;
        frame(
            GameType::PAL3,
            notice,
            None,
            Some(imgui::MouseButton::Right),
            None,
        );
        frame(
            GameType::PAL3,
            notice,
            None,
            Some(imgui::MouseButton::Left),
            Some(MarkerAnswer::Acknowledge),
        );
        frame(
            GameType::PAL3,
            notice,
            Some(imgui::Key::Space),
            None,
            Some(MarkerAnswer::Acknowledge),
        );
        frame(GameType::PAL3A, confirm, None, None, None);
        frame(
            GameType::PAL3A,
            confirm,
            Some(imgui::Key::Space),
            None,
            Some(MarkerAnswer::Yes),
        );
        frame(
            GameType::PAL3A,
            notice,
            None,
            Some(imgui::MouseButton::Right),
            Some(MarkerAnswer::Acknowledge),
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_marker_dialogs_use_scene_defaults_and_native_fragments() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let scene_text = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/SceneName.txt")
            .unwrap();
        let names = SceneNames::parse(&scene_text);
        for scene in PAL3_MARKER_SCENES {
            assert!(names.lookup(scene, "default").is_some(), "{scene}");
        }
        assert_eq!(
            MarkerPrompt::Confirm(3)
                .load_text(GameType::PAL3, 3, &names, &vfs)
                .unwrap(),
            "要去“璧山”吗？"
        );
        assert_eq!(
            MarkerPrompt::Unavailable
                .load_text(GameType::PAL3, 31, &names, &vfs)
                .unwrap(),
            "不能去“唐家堡”"
        );
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_marker_dialogs_use_scene_defaults_and_native_fragments() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let scene_text = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/SceneName.txt")
            .unwrap();
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .unwrap();
        let names = SceneNames::parse(&scene_text);
        for (marker, scene) in PAL3A_MARKER_SCENES.iter().enumerate() {
            let name = names.lookup(scene, "default").unwrap();
            for (prompt, prefix, suffix) in [
                (MarkerPrompt::Confirm(marker as i32), "Lang354", "Lang355"),
                (MarkerPrompt::Unavailable, "Lang381", "Lang382"),
            ] {
                assert_eq!(
                    prompt
                        .load_text(GameType::PAL3A, marker as i32, &names, &vfs)
                        .unwrap(),
                    format!(
                        "{}{name}{}",
                        language_entry(&language, prefix).unwrap(),
                        language_entry(&language, suffix).unwrap()
                    ),
                );
            }
        }
        for direction in SPIRIT_DIRECTIONS {
            for frame in 0..2 {
                assert_eq!(
                    load_image(&vfs, &spirit_image_path(direction, frame))
                        .unwrap()
                        .dimensions(),
                    (64, 64),
                );
            }
        }
        let cue = vfs.read_to_end("/snd/wa001.wav").unwrap();
        assert!(cue.starts_with(b"RIFF") && cue.get(8..12) == Some(b"WAVE"));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_manual_artwork_and_list_share_the_prompt_flow() {
        use crate::openpal3::{loaders::sce_loader::sce_load_from_file, scene::alpha_test_factory};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        let game = GameType::PAL3A;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
        let assets = AssetManager::new_for_game(alpha_test_factory(), vfs, game);
        let cache = ImguiTextureCache::new(alpha_test_factory());
        let mut map = WorldMapState::new(sce, game);
        map.set_uploader(SpriteUploader::new(&cache));
        map.prepare_artwork(&assets);
        assert!(map.artwork.is_some());
        assert!(map.spirit_frames.iter().flatten().all(Option::is_some));

        let ui_mgr = crate::test_imgui::ui_manager();

        let marker = [164., 299.];
        let other_marker = [130., 271.];
        let edge = [0., 300.];
        let list = [448., 126.];
        let frame = |map: &mut WorldMapState, point, down, visible| {
            ui_mgr.with_io(|io| {
                io.add_mouse_pos_event(point);
                io.add_mouse_button_event(imgui::MouseButton::Left, down);
            });
            assert_eq!(
                ui_mgr.frame(0.1, |ui| {
                    map.advance(ui, &assets, 0.1, |id| {
                        (id == 1 || (id == 0 && visible)).then_some(2)
                    })
                }),
                None
            );
            assert!(map.marker_dialog.is_none());
            assert_eq!(map.scroll, [0.; 2]);
        };
        for (point, down, visible) in [
            (edge, false, true),
            (edge, true, true),
            (marker, false, true), // Press on background cannot acquire a marker.
            (marker, true, true),
            (other_marker, false, true), // Release cannot transfer capture.
            (marker, true, true),
            (other_marker, true, true), // A front marker masks the captured widget's input.
            (marker, false, true),
            (marker, true, true),
            (edge, false, true),
            (marker, true, true),
            (marker, true, false), // Hidden while held, then shown again.
            (marker, false, true),
            (marker, true, true),
            (list, true, true), // The overlaid host list takes precedence.
            (marker, false, true),
        ] {
            frame(&mut map, point, down, visible);
        }

        for (point, access, prompt) in [
            (marker, 2, MarkerPrompt::Confirm(0)),
            (list, 1, MarkerPrompt::Unavailable),
        ] {
            let option = |id| (id == 0).then_some(access);
            let held_position = if point == marker { edge } else { point };
            for (position, down) in [
                (point, false),
                (point, true),
                (held_position, true),
                (point, false),
            ] {
                ui_mgr.with_io(|io| {
                    io.add_mouse_pos_event(position);
                    io.add_mouse_button_event(imgui::MouseButton::Left, down);
                });
                assert_eq!(
                    ui_mgr.frame(0.1, |ui| map.advance(ui, &assets, 0.1, option)),
                    None
                );
                if down {
                    assert!(map.marker_dialog.is_none(), "must wait for release");
                }
            }
            assert_eq!(
                map.marker_dialog.as_ref().map(|dialog| dialog.prompt),
                Some(prompt)
            );
            for _ in 0..7 {
                assert_eq!(
                    ui_mgr.frame(0.1, |ui| map.advance(ui, &assets, 0.1, option)),
                    None
                );
            }
            ui_mgr.with_io(|io| io.add_key_event(imgui::Key::Escape, true));
            assert_eq!(
                ui_mgr.frame(0.1, |ui| map.advance(ui, &assets, 0.1, option)),
                (access == 2).then_some(WorldMapChoice::ConfirmationAnswered),
            );
            ui_mgr.with_io(|io| io.add_key_event(imgui::Key::Escape, false));
            assert!(map.marker_dialog.is_none());
            assert!(map.spirit_travel.is_none());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_world_map_hit_tests_after_panning_and_respects_the_host_list() {
        use crate::openpal3::{loaders::sce_loader::sce_load_from_file, scene::alpha_test_factory};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        let game = GameType::PAL3;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
        let assets = AssetManager::new_for_game(alpha_test_factory(), vfs, game);
        let cache = ImguiTextureCache::new(alpha_test_factory());
        let mut map = WorldMapState::new(sce, game);
        map.set_uploader(SpriteUploader::new(&cache));
        map.prepare_artwork(&assets);
        let options = |id| (id == 1).then_some(2);

        let ui_mgr = crate::test_imgui::ui_manager();
        let frame = |map: &mut WorldMapState, size, point, down, delta| {
            ui_mgr.with_io(|io| {
                io.display_size = size;
                io.add_mouse_pos_event(point);
                io.add_mouse_button_event(imgui::MouseButton::Left, down);
            });
            assert_eq!(
                ui_mgr.frame(delta, |ui| map.advance(ui, &assets, delta, options)),
                None
            );
        };

        let size = [1170., 600.];
        map.scroll = [435., 55.];
        frame(&mut map, size, [795., 512.], true, 0.1);
        assert_eq!(map.pressed_marker, Some(1));
        assert!(map.marker_dialog.is_none());
        let edge = [799., 500.];
        frame(&mut map, size, edge, false, 0.1);
        assert_eq!(map.scroll, [459., 79.]);
        assert_eq!(
            map.marker_dialog.as_ref().unwrap().prompt,
            MarkerPrompt::Confirm(1)
        );
        frame(&mut map, size, edge, false, 0.1);
        assert_eq!(map.scroll, [459., 79.], "modal blocks edge panning");

        map.marker_dialog = None;
        let narrow = [600., 400.];
        frame(&mut map, narrow, [300., 0.], false, 0.1);
        assert_eq!(map.scroll, [459., 79.], "list blocks the covered edge");
        frame(&mut map, narrow, [100., 0.], false, 0.1);
        assert_eq!(map.scroll, [435., 55.], "uncovered edge still pans");
    }

    #[test]
    fn pal3_hidden_markers_do_not_intercept_overlapping_visible_markers() {
        let game = GameType::PAL3;
        let hit = |hidden_option| {
            hit_element(
                game,
                [0., 0., 1536., 1024.],
                [1536., 1024.],
                [672., 505.],
                |id| {
                    marker_visible(match id {
                        3 => Some(2),
                        31 => hidden_option,
                        _ => None,
                    })
                },
            )
        };
        assert_eq!(hit(None), Some(3));
        assert_eq!(hit(Some(0)), Some(3));
        assert_eq!(hit(Some(1)), Some(31));
    }

    #[test]
    fn native_artwork_hitboxes_map_to_elements_and_respect_canvas_edges() {
        let rect = artwork_rect([800., 600.], [1536., 1024.]).unwrap();
        assert!((rect[1] - 153.33333).abs() < 0.001);
        assert!((rect[3] - 293.33334).abs() < 0.001);
        assert_eq!([rect[0], rect[2]], [0., 440.]);
        assert_eq!(
            hit_element(
                GameType::PAL3,
                [0., 0., 1536., 1024.],
                [1536., 1024.],
                [130., 480.],
                |_| true,
            ),
            Some(0)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3,
                [0., 0., 1536., 1024.],
                [1536., 1024.],
                [210., 180.],
                |_| true,
            ),
            Some(9)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3,
                [0., 0., 1536., 1024.],
                [1536., 1024.],
                [25., 130.],
                |_| true,
            ),
            Some(35)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3,
                [0., 0., 1536., 1024.],
                [1536., 1024.],
                [1250., 205.],
                |_| true,
            ),
            Some(37)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3A,
                [0., 0., 1024., 1024.],
                [1024., 1024.],
                [380., 510.],
                |_| true,
            ),
            Some(0)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3A,
                [0., 0., 1024., 1024.],
                [1024., 1024.],
                [480., 600.],
                |_| true,
            ),
            Some(15)
        );
        assert_eq!(
            hit_element(
                GameType::PAL3A,
                [0., 0., 1024., 1024.],
                [1024., 1024.],
                [1024., 1024.],
                |_| true,
            ),
            None
        );
        assert_eq!(
            hit_element(
                GameType::PAL3A,
                [100., 50., 512., 512.],
                [1024., 1024.],
                [290., 305.],
                |_| true,
            ),
            Some(0)
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_world_map_spirit_has_two_frames_per_direction() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for direction in SPIRIT_DIRECTIONS {
            for frame in 0..2 {
                let path = spirit_image_path(direction, frame);
                assert_eq!(load_image(&vfs, &path).unwrap().dimensions(), (64, 64));
            }
            assert!(vfs.read_to_end(&spirit_image_path(direction, 2)).is_err());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_map_scripts_supply_native_destination_procedures() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, game, count, proc, point, dimensions) in [
            (
                "PAL3_ASSET_PATH",
                GameType::PAL3,
                38,
                131,
                [650., 530.],
                (1536, 1024),
            ),
            (
                "PAL3A_ASSET_PATH",
                GameType::PAL3A,
                11,
                100,
                [380., 510.],
                (1024, 1024),
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
            let mut map = WorldMapState::new(sce, game);
            assert_eq!(map.destinations.len(), count);
            let canvas = [dimensions.0 as f32, dimensions.1 as f32];
            let id = hit_element(game, [0., 0., canvas[0], canvas[1]], canvas, point, |_| {
                true
            })
            .unwrap();
            assert_eq!(id + 100, proc as i32);
            let mut state = PersistentState::new(game.config_key().into());
            for selection in [id.to_string(), proc.to_string(), "唐家堡".into()] {
                for option in [0, 1, 2] {
                    assert!(state.set_big_map_element(game, id, option));
                    let current = |element| state.big_map_option(element);
                    assert_eq!(map.choose(&selection, current).is_ok(), option == 2);
                    assert_eq!(
                        map.take_pending(&current),
                        (option == 2).then_some(WorldMapChoice::Destination(proc))
                    );
                }
            }
            if game == GameType::PAL3A {
                for unavailable in [103, 106, 109, 112, 115] {
                    assert!(state.set_big_map_element(game, unavailable - 100, 2));
                    assert!(
                        map.choose(&unavailable.to_string(), |id| state.big_map_option(id))
                            .is_err()
                    );
                }
            }
            assert_eq!(load_artwork(&vfs, game).unwrap().dimensions(), dimensions);
            for (index, element) in elements(game).iter().enumerate() {
                if game == GameType::PAL3A && index == 3 {
                    continue;
                }
                let path = format!("/basedata/basedata/ui/bigmap/element/{}.tga", element.asset);
                assert!(load_image(&vfs, &path).is_ok(), "{path}");
            }
        }
    }

    #[test]
    fn q05_override_requires_pal3a_and_exact_story_scene_and_block() {
        for (game, story, scene, block) in [
            (GameType::PAL3, Some(60100), "Q05", "Q05"),
            (GameType::PAL3A, None, "Q05", "Q05"),
            (GameType::PAL3A, Some(60099), "Q05", "Q05"),
            (GameType::PAL3A, Some(60101), "Q05", "Q05"),
            (GameType::PAL3A, Some(60100), "Q05", "Q03"),
            (GameType::PAL3A, Some(60100), "Q03", "Q05"),
        ] {
            let mut state = PersistentState::new(game.config_key().into());
            state.set_scene_name(scene.into(), block.into());
            if let Some(story) = story {
                state.set_global(G_STORY, story);
            }
            assert!(state.set_big_map_element(game, 0, 2));
            apply_activation_options(game, &mut state);
            assert_eq!(
                state.big_map_option(0),
                Some(2),
                "{} {story:?} {scene}/{block}",
                game.config_key()
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_q05_activation_limits_travel_to_five_routes() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let game = GameType::PAL3A;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let q05 = sce_load_from_file(&vfs, "/scene/sce/Sce/q05.sce");
        // Celebration sets g_story; the Shengzhou exit invokes SwitchRS(13).
        assert_eq!(
            &q05.procs[&2004].inst[8695..8705],
            &[13, 0, 1, 0, 0xc4, 0xea, 0, 0, 0, 0x80]
        );
        assert!(
            q05.procs[&1501]
                .inst
                .ends_with(&[102, 0, 0, 0, 13, 0, 0, 0])
        );

        let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
        let mut map = WorldMapState::new(sce, game);
        let mut state = PersistentState::new(game.config_key().into());
        state.set_scene_name("q05".into(), "Q05".into());
        state.set_global(G_STORY, 60100);
        for id in 0..16 {
            assert!(state.set_big_map_element(game, id, 2));
        }
        apply_activation_options(game, &mut state);
        let options = [0, 0, 2, 2, 2, 2, 1, 2, 2, 0, 0, 0, 0, 0, 0, 0];
        let option = |id| state.big_map_option(id);
        for (id, expected) in (0..16).zip(options) {
            assert_eq!(option(id), Some(expected), "option for element {id}");
            assert_eq!(
                state.big_map_flag(id),
                expected != 0,
                "flag for element {id}"
            );
            assert_eq!(marker_visible(option(id)), expected != 0);
            let proc = 100 + id as u32;
            let allowed = [102, 104, 105, 107, 108].contains(&proc);
            assert_eq!(
                map.choose(&proc.to_string(), option).is_ok(),
                allowed,
                "route {proc}"
            );
            assert_eq!(
                map.take_pending(&option),
                allowed.then_some(WorldMapChoice::Destination(proc))
            );
        }
    }
}
