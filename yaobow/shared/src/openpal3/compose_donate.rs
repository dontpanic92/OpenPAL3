use std::{collections::HashMap, rc::Rc};

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    radiance::UiManager,
    rendering::RenderingEngine,
    ui::{ImmediateWindowOptions, UiDrawLayer, UiKey, UiMouseButton, UiRect, UiSprite},
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};
use serde::{Deserialize, Serialize};

use super::{
    G_STORY,
    asset_manager::AssetManager,
    comdef::IPal3UiAtlas,
    compose_donate_carousel::{CarouselScene, CarouselState},
    encampment::language_entry,
    loaders::stats::StatsData,
    states::persistent_state::PersistentState,
};
use crate::GameType;

const GROUPS: usize = 5;
const SLOTS: usize = 10;
const ASSIS_LANGUAGE: &str = "/basedata/basedata/AssisLang.lang";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotVisual {
    Hidden,
    Donate,
    MissingMaterial,
    LowFavor,
    Compose,
    ComposeNeedsMaterial,
    Composed,
}

impl SlotVisual {
    fn sprite_index(self) -> Option<usize> {
        match self {
            Self::Hidden => None,
            Self::Donate => Some(0),
            Self::MissingMaterial => Some(1),
            Self::LowFavor => Some(2),
            Self::Compose => Some(3),
            Self::ComposeNeedsMaterial => Some(4),
            Self::Composed => Some(5),
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Record {
    item: Option<u32>,
    donated: bool,
    composed: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct History([[Record; SLOTS]; GROUPS]);

impl History {
    pub(crate) fn completed_title(&self) -> bool {
        self.0[1..].iter().flatten().all(|record| record.composed)
    }

    fn register(&mut self, group: usize, item: u32) {
        let rows = &mut self.0[group];
        if !rows.iter().any(|row| row.item == Some(item))
            && let Some(row) = rows.iter_mut().find(|row| row.item.is_none())
        {
            row.item = Some(item);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Donate,
    Compose,
}

struct Dialogue {
    text: String,
    yes: String,
    no: String,
}

struct RoleConfig {
    donate_favor: i32,
    compose_favor: i32,
    greetings: [String; 4],
    donate: Dialogue,
    compose: Dialogue,
    no_source: String,
    no_favor: String,
    composed: String,
    portraits: [String; 6],
}

struct UiLabels {
    roles: [String; 4],
    favor_gain: String,
    exit_prompt: String,
}

impl UiLabels {
    fn load(vfs: &mini_fs::MiniFs) -> Self {
        let text = vfs.read_to_end_from_gbk(ASSIS_LANGUAGE).ok();
        let entry = |key: &str, fallback: &str| {
            text.as_deref()
                .and_then(|src| language_entry(src, key))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.replace("\\n", "\n"))
                .unwrap_or_else(|| fallback.to_owned())
        };
        Self {
            roles: [
                entry("Lang423", "温慧"),
                entry("Lang424", "王蓬絮"),
                entry("Lang425", "星璇"),
                entry("Lang426", "雷元戈"),
            ],
            favor_gain: entry("Lang427", "好感度上升"),
            exit_prompt: entry("Lang435", "是否离开赠送合成系统？"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Portrait {
    Greeting,
    Donate,
    MissingMaterial,
    LowFavor,
    Compose,
    Composed,
}

impl RoleConfig {
    fn load_all(vfs: &mini_fs::MiniFs) -> Result<[Self; 4]> {
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/CompDonate.txt")
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Self::parse_all(&text)
    }

    fn parse_all(text: &str) -> Result<[Self; 4]> {
        let section = |name| -> Result<_> {
            let mut lines = text.lines();
            lines
                .find(|line| {
                    let line = line.trim();
                    line.eq_ignore_ascii_case(name)
                        || line.split_once(',').is_some_and(|(begin, section)| {
                            begin.trim().eq_ignore_ascii_case("Begin")
                                && section.trim().eq_ignore_ascii_case(name)
                        })
                })
                .with_context(|| format!("missing Compose/Donate section {name}"))?;
            let section = lines
                .take_while(|line| {
                    let line = line.trim().to_ascii_lowercase();
                    !line.starts_with("begin,") && line != "end"
                })
                .collect::<Vec<_>>()
                .join("\n");
            let field = |key: &str| -> Result<String> {
                Ok(language_entry(&section, key)
                    .with_context(|| format!("missing Compose/Donate {name}/{key}"))?
                    .trim()
                    .replace("\\n", "\n"))
            };
            let prompt = |key: &str| -> Result<Dialogue> {
                Ok(Dialogue {
                    text: field(key)?,
                    yes: field(&format!("{key}_YES"))?,
                    no: field(&format!("{key}_NO"))?,
                })
            };
            let lang1 = field("LANG1")?;
            let greetings = [
                lang1.clone(),
                field("LANG2").unwrap_or_else(|_| lang1.clone()),
                field("LANG3").unwrap_or_else(|_| lang1.clone()),
                field("LANG4").unwrap_or(lang1),
            ];
            Ok(Self {
                donate_favor: field("ADDINTIMACY_DONATE")?.parse()?,
                compose_favor: field("ADDINTIMACY_COMPOSE")?.parse()?,
                greetings,
                donate: prompt("HASKEY")?,
                compose: prompt("CANCOMPOSE")?,
                no_source: field("NOSOURCE")?,
                no_favor: field("NOINTIMACY")?,
                composed: field("COMPOSED")?,
                portraits: [
                    field("NONE_PIC")?,
                    field("HASKEY_PIC")?,
                    field("NOSOURCE_PIC")?,
                    field("NOINTIMACY_PIC")?,
                    field("CANCOMPOSE_PIC")?,
                    field("COMPOSED_PIC")?,
                ]
                .map(|path| path.replace('\\', "/")),
            })
        };
        Ok([
            section("sec1")?,
            section("sec2")?,
            section("sec3")?,
            section("sec4")?,
        ])
    }
}

#[derive(Clone, Copy)]
struct Selection {
    group: usize,
    slot: usize,
}

impl Selection {
    fn recipe<'a>(
        self,
        state: &PersistentState,
        data: &'a StatsData,
    ) -> Option<(Record, &'a fileformats::pal3::gdb::ItemDefinition)> {
        let row = state.compose_donate().0[self.group][self.slot];
        Some((row, data.item(row.item?)?))
    }

    fn slot_visual(self, state: &PersistentState, data: &StatsData) -> SlotVisual {
        if data.game() != GameType::PAL3A || !state.party().contains(self.group as i32) {
            return SlotVisual::Hidden;
        }
        let Some((row, key)) = self.recipe(state, data) else {
            return SlotVisual::Hidden;
        };
        let Some(recipe) = key.compose_donate else {
            return SlotVisual::Hidden;
        };
        if recipe.group as usize != self.group || state.inventory().quantity(key.id) <= 0 {
            return SlotVisual::Hidden;
        }
        if !row.donated {
            return SlotVisual::Donate;
        }
        let has_material = state.inventory().quantity(recipe.material) > 0;
        // Native 0x51fc56..0x51fd38: state 3 (hc2) when donated, not composed, and lacking material;
        // state 4 (hc3) when favor is below requirement; state 5 splits into hc9 (repeatable
        // already-composed without material) and hc4 (ready to compose); state 6 (hc5) when
        // one-shot (groups 1..=2) is already composed.
        if !has_material && !row.composed {
            return SlotVisual::MissingMaterial;
        }
        if (state.favor(self.group as i32) as u32) < recipe.required_favor {
            return SlotVisual::LowFavor;
        }
        let repeatable = self.group >= 3;
        if row.composed && !repeatable {
            SlotVisual::Composed
        } else if row.composed && !has_material {
            SlotVisual::ComposeNeedsMaterial
        } else {
            SlotVisual::Compose
        }
    }

    fn available(self, state: &PersistentState, data: &StatsData) -> Option<Action> {
        match self.slot_visual(state, data) {
            SlotVisual::Donate => Some(Action::Donate),
            SlotVisual::Compose => Some(Action::Compose),
            _ => None,
        }
    }

    fn confirm(
        self,
        action: Action,
        state: &mut PersistentState,
        data: &StatsData,
        config: &RoleConfig,
    ) -> Result<()> {
        ensure!(
            self.available(state, data) == Some(action),
            "recipe action no longer available"
        );
        let (_, key) = self
            .recipe(state, data)
            .context("missing registered recipe")?;
        let recipe = key.compose_donate.context("missing recipe metadata")?;
        let favor = match action {
            Action::Donate => {
                state.compose_donate_mut().0[self.group][self.slot].donated = true;
                config.donate_favor
            }
            Action::Compose => {
                ensure!(
                    data.item(recipe.material).is_some() && data.item(recipe.output).is_some(),
                    "invalid material or output for recipe {}",
                    key.id
                );
                let bag = state.inventory_mut();
                bag.remove_one(recipe.material);
                bag.add_stack(recipe.output, 1);
                state.compose_donate_mut().0[self.group][self.slot].composed = true;
                config.compose_favor
            }
        };
        state.add_favor(self.group as i32, favor);
        Ok(())
    }
}

pub(crate) struct Session {
    config: [RoleConfig; 4],
    labels: UiLabels,
    group: usize,
    greeting_index: usize,
    selection: Option<Selection>,
    hovered_slot: Option<usize>,
    focused_slot: Option<usize>,
    pending: Option<(Selection, Action)>,
    choice_index: usize,
    result: Option<(String, Portrait)>,
    favor_popup: Option<String>,
    exit_confirm: bool,
    exit_requested: bool,
    strip: Option<ComRc<ISprite>>,
    slot_icons: [Option<ComRc<ISprite>>; 6],
    slot_frames: [Option<ComRc<ISprite>>; 2],
    exit: [Option<ComRc<ISprite>>; 3],
    dialog_bg: Option<ComRc<ISprite>>,
    choice_bg: Option<ComRc<ISprite>>,
    modal_bg: Option<ComRc<ISprite>>,
    yes_btn: [Option<ComRc<ISprite>>; 3],
    no_btn: [Option<ComRc<ISprite>>; 3],
    modal_yes_pressed: bool,
    modal_no_pressed: bool,
    modal_yes_clicked: bool,
    modal_no_clicked: bool,
    exit_pressed: bool,
    portraits: HashMap<String, Option<ComRc<ISprite>>>,
    carousel: CarouselState,
    carousel_scene: Option<CarouselScene>,
}

pub(crate) const GREETING_CUE: &str = "wa016";

#[derive(Default)]
pub(crate) struct Frame {
    pub(crate) close: bool,
    pub(crate) cue: Option<&'static str>,
}

fn slot_icon_rect(slot: usize) -> [f32; 4] {
    let x = 7. + 74. * slot as f32;
    [x, 3., x + 54., 58.]
}

fn slot_frame_rect(slot: usize) -> [f32; 4] {
    // Retail creates a 128x63 button at (-4 + 74*slot, 1) for the 128x64 power-of-two TGA;
    // UIArtist.plug trims transparent right padding to 77x63, centering over the 54x55 icon.
    let x = -4. + 74. * slot as f32;
    [x, 1., x + 77., 64.]
}

fn viewport_transform(ui: &UiManager) -> Option<([f32; 2], f32)> {
    let [w, h] = ui.frame_input().viewport.size;
    let scale = (w / 800.).min(h / 600.);
    (scale > 0.).then(|| ([(w - 800. * scale) * 0.5, (h - 600. * scale) * 0.5], scale))
}

fn with_window<R>(
    ui: &UiManager,
    id: &str,
    position: [f32; 2],
    size: [f32; 2],
    no_inputs: bool,
    body: impl FnOnce(&radiance::ui::ImmediateUi<'_>) -> R,
) -> Option<R> {
    ui.with_immediate_window(
        id,
        ImmediateWindowOptions {
            position: Some(position),
            size: Some(size),
            title_bar: false,
            draw_background: false,
            scroll_bar: false,
            movable: false,
            resizable: false,
            save_settings: false,
            no_inputs,
            ..Default::default()
        },
        body,
    )
}

impl Session {
    pub(crate) fn eligible(state: &PersistentState) -> bool {
        state.app_name() == GameType::PAL3A.app_name()
            && state
                .get_global(G_STORY)
                .is_some_and(|story| story >= 60100)
            && state.party().members().any(|role| role != 0)
    }

    pub(crate) fn open(
        vfs: &mini_fs::MiniFs,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> Result<Self> {
        let config = RoleConfig::load_all(vfs)?;
        let labels = UiLabels::load(vfs);
        let group = state
            .party()
            .members()
            .find(|&role| role != 0)
            .context("no Compose/Donate companion")? as usize;
        // The native list registers keys in bag order when their companion's tab is visited.
        let mut session = Self {
            config,
            labels,
            group,
            greeting_index: 0,
            selection: None,
            hovered_slot: None,
            focused_slot: None,
            pending: None,
            choice_index: 0,
            result: None,
            favor_popup: None,
            exit_confirm: false,
            exit_requested: false,
            strip: None,
            slot_icons: Default::default(),
            slot_frames: Default::default(),
            exit: Default::default(),
            dialog_bg: None,
            choice_bg: None,
            modal_bg: None,
            yes_btn: Default::default(),
            no_btn: Default::default(),
            modal_yes_pressed: false,
            modal_no_pressed: false,
            modal_yes_clicked: false,
            modal_no_clicked: false,
            exit_pressed: false,
            portraits: HashMap::new(),
            carousel: CarouselState::new(state, group),
            carousel_scene: None,
        };
        session.select_group(group, data, state);
        Ok(session)
    }

    fn select_group(&mut self, group: usize, data: &StatsData, state: &mut PersistentState) {
        let keys = state
            .inventory()
            .stacks()
            .iter()
            .filter_map(|stack| {
                let recipe = data.item(stack.id)?.compose_donate?;
                (recipe.group as usize == group).then_some(stack.id)
            })
            .collect::<Vec<_>>();
        for key in keys {
            state.compose_donate_mut().register(group, key);
        }
        if self.group != group {
            self.greeting_index = (self.greeting_index + 1) % 4;
        }
        self.group = group;
        self.carousel.snap_to_group(group);
        self.selection = None;
        self.hovered_slot = None;
        self.focused_slot = None;
        self.pending = None;
        self.result = None;
    }

    fn activate_slot(
        &mut self,
        slot: usize,
        data: &StatsData,
        state: &PersistentState,
    ) -> Option<&'static str> {
        let selection = Selection {
            group: self.group,
            slot,
        };
        let visual = selection.slot_visual(state, data);
        if visual == SlotVisual::Hidden {
            return None;
        }
        self.selection = Some(selection);
        self.focused_slot = Some(slot);
        self.result = None;
        self.choice_index = 0;
        match visual {
            SlotVisual::Donate => {
                self.pending = Some((selection, Action::Donate));
                Some(GREETING_CUE)
            }
            SlotVisual::Compose => {
                self.pending = Some((selection, Action::Compose));
                Some(GREETING_CUE)
            }
            _ => {
                self.pending = None;
                Some("wa001")
            }
        }
    }

    pub(crate) fn load_art(
        &mut self,
        vfs: &mini_fs::MiniFs,
        atlas: &IPal3UiAtlas,
        uploader: Option<&SpriteUploader>,
    ) {
        let load_tga = |path: &str| -> Option<ComRc<ISprite>> {
            if let Some(sprite) = atlas.sprite(path) {
                return Some(sprite);
            }
            let uploader = uploader?;
            let full = format!("/basedata/basedata/{path}");
            let bytes = vfs.read_to_end(&full).ok()?;
            let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .ok()?
                .to_rgba8();
            let (w, h) = rgba.dimensions();
            uploader.upload(rgba.into_raw(), w, h)
        };
        let sprite = |path: &str| {
            let sprite = load_tga(path);
            if sprite.is_none() {
                log::warn!("Missing PAL3A Compose/Donate sprite {path}");
            }
            sprite
        };
        let zshc = |name| sprite(&format!("ui/subgame/zshc/{name}.tga"));
        self.strip = zshc("hcdb");
        let hc2 = zshc("hc2");
        let hc9 = load_tga("ui/subgame/zshc/hc9.tga").or_else(|| hc2.clone());
        self.slot_icons = [zshc("hc1"), hc2, zshc("hc3"), zshc("hc4"), hc9, zshc("hc5")];
        self.slot_frames = ["hc8", "hc7"].map(zshc);
        self.exit = ["sub_exit0", "sub_exit1", "sub_exit2"].map(zshc);
        self.dialog_bg = sprite("ui/dlg/bigbk.tga").or_else(|| sprite("ui/flex/dlg.tga"));
        self.choice_bg = sprite("ui/dlg/selbk.tga")
            .or_else(|| sprite("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga"));
        self.modal_bg = sprite("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga");
        self.yes_btn = ["Yes0", "Yes1", "Yes2"]
            .map(|name| sprite(&format!("ui/GameMainUI/MUIDialog/Normal/{name}.tga")));
        self.no_btn = ["No0", "No1", "No2"]
            .map(|name| sprite(&format!("ui/GameMainUI/MUIDialog/Normal/{name}.tga")));
        if uploader.is_some() {
            for name in self.config.iter().flat_map(|role| &role.portraits) {
                if self.portraits.contains_key(name) {
                    continue;
                }
                let sprite = load_tga(name);
                if sprite.is_none() {
                    log::warn!(
                        "Cannot load PAL3A Compose/Donate portrait /basedata/basedata/{name}"
                    );
                }
                self.portraits.insert(name.clone(), sprite);
            }
        }
    }

    pub(crate) fn load_carousel(&mut self, assets: &Rc<AssetManager>) {
        match CarouselScene::load(assets, &self.carousel) {
            Ok(scene) => self.carousel_scene = Some(scene),
            Err(error) => log::warn!("Cannot load PAL3A Compose/Donate 3D carousel: {error:#}"),
        }
    }

    pub(crate) fn render_carousel(
        &mut self,
        ui: &UiManager,
        assets: &AssetManager,
        renderer: &mut dyn RenderingEngine,
    ) {
        let Some((origin, scale)) = viewport_transform(ui) else {
            return;
        };
        if let Some(scene) = &mut self.carousel_scene {
            scene.render(
                ui,
                assets,
                renderer,
                &self.carousel,
                ui.delta_time(),
                origin,
                scale,
            );
        }
    }

    fn portrait(&self, data: &StatsData, state: &PersistentState) -> Portrait {
        if let Some((_, portrait)) = &self.result {
            return *portrait;
        }
        let Some(selection) = self
            .selection
            .or(self.pending.map(|(selection, _)| selection))
        else {
            return Portrait::Greeting;
        };
        match selection.slot_visual(state, data) {
            SlotVisual::Hidden => Portrait::Greeting,
            SlotVisual::Donate => Portrait::Donate,
            SlotVisual::MissingMaterial | SlotVisual::ComposeNeedsMaterial => {
                Portrait::MissingMaterial
            }
            SlotVisual::LowFavor => Portrait::LowFavor,
            SlotVisual::Compose => Portrait::Compose,
            SlotVisual::Composed => Portrait::Composed,
        }
    }

    fn active_dialogue(&self, data: &StatsData, state: &PersistentState) -> String {
        if let Some((text, _)) = &self.result {
            return text.clone();
        }
        let config = &self.config[self.group - 1];
        if let Some((selection, action)) = self.pending
            && let Some((_, key)) = selection.recipe(state, data)
        {
            let prompt = match action {
                Action::Donate => &config.donate,
                Action::Compose => &config.compose,
            };
            return recipe_text(&prompt.text, key, data);
        }
        if let Some(selection) = self.selection
            && let Some((_, key)) = selection.recipe(state, data)
        {
            let template = match selection.slot_visual(state, data) {
                SlotVisual::Donate => &config.donate.text,
                SlotVisual::Compose => &config.compose.text,
                SlotVisual::Composed => &config.composed,
                SlotVisual::LowFavor => &config.no_favor,
                SlotVisual::MissingMaterial | SlotVisual::ComposeNeedsMaterial => &config.no_source,
                SlotVisual::Hidden => &config.greetings[self.greeting_index],
            };
            return recipe_text(template, key, data);
        }
        config.greetings[self.greeting_index].clone()
    }

    fn modal_active(&self) -> bool {
        self.exit_confirm || self.favor_popup.is_some() || self.pending.is_some()
    }

    pub(crate) fn draw_art(
        &mut self,
        ui: &UiManager,
        data: &StatsData,
        state: &PersistentState,
    ) -> bool {
        let Some((origin, scale)) = viewport_transform(ui) else {
            return false;
        };
        let pos = |x, y| [origin[0] + x * scale, origin[1] + y * scale];
        let sprite = |art: Option<&ComRc<ISprite>>, left, top, right, bottom| {
            let Some(art) = art else { return false };
            ui.with_surface(UiDrawLayer::Background, |surface| {
                let texture = radiance::ui::UiTextureId(art.com_id());
                if !surface.has_texture(texture) {
                    return false;
                }
                let min = pos(left, top);
                let max = pos(right, bottom);
                surface.draw_sprite(
                    UiSprite::new(texture, [art.u0(), art.v0(), art.u1(), art.v1()]),
                    UiRect::new(min[0], min[1], max[0] - min[0], max[1] - min[1]),
                );
                true
            })
        };
        // Retail order (0x51fd9c..0x51fe18): top strip, 10 recipe icons + active hover frame,
        // exit button, portrait, bottom RoleDialog (bigbk), optional UIRoleSelect (selbk).
        sprite(self.strip.as_ref(), 0., 0., 800., 58.);
        let pointer = ui.frame_input().pointer;
        let [mx, my] = [pointer.x, pointer.y];
        let turning = self.carousel.is_rotating() && self.carousel.selected_group() != self.group;
        let interactive = !self.modal_active() && self.result.is_none() && !turning;
        let mut hovered_slot = None;
        if !turning {
            for slot in 0..SLOTS {
                let visual = Selection {
                    group: self.group,
                    slot,
                }
                .slot_visual(state, data);
                let Some(icon_idx) = visual.sprite_index() else {
                    continue;
                };
                let [l, t, r, b] = slot_icon_rect(slot);
                sprite(self.slot_icons[icon_idx].as_ref(), l, t, r, b);
                let [sl, st] = pos(l, t);
                let [sr, sb] = pos(r, b);
                if interactive && (sl..sr).contains(&mx) && (st..sb).contains(&my) {
                    hovered_slot = Some(slot);
                }
            }
        }
        self.hovered_slot = hovered_slot;
        if !turning && let Some(active) = hovered_slot.or(self.focused_slot) {
            let visual = Selection {
                group: self.group,
                slot: active,
            }
            .slot_visual(state, data);
            if visual != SlotVisual::Hidden {
                let [fl, ft, fr, fb] = slot_frame_rect(active);
                let frame_idx = usize::from(hovered_slot == Some(active));
                sprite(
                    self.slot_frames[frame_idx]
                        .as_ref()
                        .or(self.slot_frames[0].as_ref()),
                    fl,
                    ft,
                    fr,
                    fb,
                );
            }
        }

        let portrait = self.portrait(data, state);
        let name = &self.config[self.group - 1].portraits[portrait as usize];
        sprite(
            self.portraits.get(name).and_then(Option::as_ref),
            544.,
            96.,
            800.,
            600.,
        );
        if !sprite(self.dialog_bg.as_ref(), 0., 450., 800., 600.) {
            ui.draw_rect_filled_on_layer(
                UiDrawLayer::Background,
                pos(0., 450.),
                pos(800., 600.),
                [0.06, 0.08, 0.14, 0.88],
                0.,
            );
        }
        if self.pending.is_some() && !sprite(self.choice_bg.as_ref(), 193., 315., 607., 440.) {
            ui.draw_rect_filled_on_layer(
                UiDrawLayer::Background,
                pos(193., 315.),
                pos(607., 440.),
                [0.06, 0.08, 0.16, 0.92],
                0.,
            );
        }

        let [left, top] = pos(740., 0.);
        let [right, bottom] = pos(800., 62.);
        let hovered = interactive && (left..right).contains(&mx) && (top..bottom).contains(&my);
        let left_button = UiMouseButton::Left;
        if ui.is_mouse_clicked(left_button) {
            self.exit_pressed = hovered;
        }
        let index = if hovered && self.exit_pressed && ui.is_mouse_down(left_button) {
            2
        } else {
            usize::from(hovered)
        };
        let drawn = sprite(
            self.exit[index].as_ref().or(self.exit[0].as_ref()),
            740.,
            0.,
            800.,
            62.,
        );
        let clicked = if ui.is_mouse_down(left_button) {
            self.exit_pressed &= drawn;
            false
        } else {
            std::mem::take(&mut self.exit_pressed)
                && drawn
                && hovered
                && ui.is_mouse_released(left_button)
        };
        if clicked {
            self.exit_requested = true;
        }

        // Retail MUIDialog backgrounds + Yes/No buttons for exit confirm (+0xa5c0) and favor gain (+0x9af0).
        if self.exit_confirm {
            if !sprite(self.modal_bg.as_ref(), 250., 200., 550., 300.) {
                ui.draw_rect_filled_on_layer(
                    UiDrawLayer::Background,
                    pos(250., 200.),
                    pos(550., 300.),
                    [0.06, 0.08, 0.16, 0.94],
                    0.,
                );
            }
        } else if self.favor_popup.is_some()
            && !sprite(self.modal_bg.as_ref(), 300., 200., 518., 296.)
        {
            ui.draw_rect_filled_on_layer(
                UiDrawLayer::Background,
                pos(300., 200.),
                pos(518., 296.),
                [0.06, 0.08, 0.16, 0.94],
                0.,
            );
        }
        let draw_modal_btn = |sprites: &[Option<ComRc<ISprite>>; 3],
                              pressed: &mut bool,
                              l: f32,
                              t: f32,
                              r: f32,
                              b: f32|
         -> bool {
            let [sl, st] = pos(l, t);
            let [sr, sb] = pos(r, b);
            let over = (sl..sr).contains(&mx) && (st..sb).contains(&my);
            if ui.is_mouse_clicked(left_button) {
                *pressed = over;
            }
            let idx = if over && *pressed && ui.is_mouse_down(left_button) {
                2
            } else {
                usize::from(over)
            };
            if !sprite(sprites[idx].as_ref().or(sprites[0].as_ref()), l, t, r, b) {
                let fill = if idx == 2 {
                    [0.28, 0.34, 0.48, 0.95]
                } else if idx == 1 {
                    [0.20, 0.26, 0.40, 0.95]
                } else {
                    [0.12, 0.16, 0.28, 0.92]
                };
                ui.draw_rect_filled_on_layer(UiDrawLayer::Background, [sl, st], [sr, sb], fill, 0.);
            }
            if ui.is_mouse_down(left_button) {
                false
            } else {
                std::mem::take(pressed) && over && ui.is_mouse_released(left_button)
            }
        };

        if self.exit_confirm {
            if draw_modal_btn(
                &self.yes_btn,
                &mut self.modal_yes_pressed,
                284.,
                267.,
                374.,
                292.,
            ) {
                self.modal_yes_clicked = true;
            }
            if draw_modal_btn(
                &self.no_btn,
                &mut self.modal_no_pressed,
                426.,
                267.,
                516.,
                292.,
            ) {
                self.modal_no_clicked = true;
            }
        } else if self.favor_popup.is_some() {
            if draw_modal_btn(
                &self.yes_btn,
                &mut self.modal_yes_pressed,
                364.,
                263.,
                454.,
                288.,
            ) {
                self.modal_yes_clicked = true;
            }
        } else {
            self.modal_yes_pressed = false;
            self.modal_no_pressed = false;
            self.modal_yes_clicked = false;
            self.modal_no_clicked = false;
        }
        false
    }

    pub(crate) fn update(
        &mut self,
        ui: &UiManager,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> Frame {
        let mut frame = Frame::default();
        let Some((origin, scale)) = viewport_transform(ui) else {
            return frame;
        };
        let pos = |x, y| [origin[0] + x * scale, origin[1] + y * scale];
        let escape = ui.is_key_pressed_no_repeat(UiKey::Escape);
        let enter = ui.is_key_pressed_no_repeat(UiKey::Enter);
        let space = ui.is_key_pressed_no_repeat(UiKey::Space);
        let left_click = ui.is_mouse_clicked(UiMouseButton::Left);

        self.carousel.advance(ui.delta_time());
        if self.carousel.selected_group() != self.group {
            if self.carousel.is_rotating() {
                // Retail (0x520529 -> 0x520bff): hide strip and clear selection while turning.
                self.selection = None;
                self.hovered_slot = None;
                self.focused_slot = None;
                self.pending = None;
                self.result = None;
            } else {
                // Retail (0x520539 -> 0x520a82): commit the new companion once turntable arrives.
                let next = self.carousel.selected_group();
                self.select_group(next, data, state);
                frame.cue = Some(GREETING_CUE);
            }
        }

        if std::mem::take(&mut self.exit_requested) && !self.exit_confirm {
            self.exit_confirm = true;
            frame.cue = Some("wa001");
        }

        // 1. Bottom dialogue box (retail RoleDialog +0x69c0 at (0, 450, 800, 600)).
        let dialogue_text = self.active_dialogue(data, state);
        let companion_name = &self.labels.roles[self.group - 1];
        let selected_name = self
            .selection
            .and_then(|s| s.recipe(state, data))
            .map(|(_, key)| key.name.as_str());
        with_window(
            ui,
            "##compose_donate_dialog",
            pos(44., 466.),
            [540. * scale, 120. * scale],
            true,
            |imm| {
                imm.set_window_font_scale(super::ui_art::retail_font_scale(
                    scale,
                    imm.current_font_size(),
                ));
                if let Some(item_name) = selected_name {
                    imm.text(format!(
                        "{companion_name}  （好感度：{}）  [{item_name}]",
                        state.favor(self.group as i32)
                    ));
                } else {
                    imm.text(format!(
                        "{companion_name}  （好感度：{}）",
                        state.favor(self.group as i32)
                    ));
                }
                imm.separator();
                imm.text_wrapped(&dialogue_text);
                imm.set_window_font_scale(1.);
            },
        );

        // 2. Exit confirmation modal (+0xa5c0, rect (250, 200, 550, 300), retail MUIDialog).
        if self.exit_confirm {
            let confirmed = enter || space || std::mem::take(&mut self.modal_yes_clicked);
            let cancelled = escape || std::mem::take(&mut self.modal_no_clicked);
            with_window(
                ui,
                "##compose_donate_exit",
                pos(266., 216.),
                [268. * scale, 48. * scale],
                true,
                |imm| {
                    imm.set_window_font_scale(super::ui_art::retail_font_scale(
                        scale,
                        imm.current_font_size(),
                    ));
                    imm.text_wrapped(&self.labels.exit_prompt);
                    imm.set_window_font_scale(1.);
                },
            );
            if confirmed {
                self.exit_confirm = false;
                frame.close = true;
            } else if cancelled {
                self.exit_confirm = false;
            }
            return frame;
        }

        // 3. Favor-gain modal (+0x9af0, rect (300, 200, 518, 296), "%s%s %d", retail MUIDialog).
        if let Some(popup) = self.favor_popup.clone() {
            let dismiss = enter || space || escape || std::mem::take(&mut self.modal_yes_clicked);
            with_window(
                ui,
                "##compose_donate_favor",
                pos(314., 216.),
                [190. * scale, 44. * scale],
                true,
                |imm| {
                    imm.set_window_font_scale(super::ui_art::retail_font_scale(
                        scale,
                        imm.current_font_size(),
                    ));
                    imm.text_wrapped(&popup);
                    imm.set_window_font_scale(1.);
                },
            );
            if dismiss {
                self.favor_popup = None;
                self.result = None;
            }
            return frame;
        }

        // 4. Composed / error result acknowledgement when no favor popup is shown.
        if self.result.is_some() {
            if enter || space || escape || left_click {
                self.result = None;
            }
            return frame;
        }

        // 5. Yes/No choice list (+0x6c90 UIRoleSelect, rect (193, 315, 607, 440), 414x125).
        if let Some((selection, action)) = self.pending {
            let config = &self.config[self.group - 1];
            if let Some((_, key)) = selection.recipe(state, data) {
                if ui.is_key_pressed_no_repeat(UiKey::UpArrow)
                    || ui.is_key_pressed_no_repeat(UiKey::DownArrow)
                {
                    self.choice_index = 1 - self.choice_index;
                }
                let prompt = match action {
                    Action::Donate => &config.donate,
                    Action::Compose => &config.compose,
                };
                let mut decide = None;
                with_window(
                    ui,
                    "##compose_donate_choices",
                    pos(211., 331.),
                    [378. * scale, 96. * scale],
                    false,
                    |imm| {
                        if imm.selectable(
                            "##compose_donate_yes",
                            &prompt.yes,
                            self.choice_index == 0,
                        ) {
                            decide = Some(true);
                        }
                        if imm.selectable("##compose_donate_no", &prompt.no, self.choice_index == 1)
                        {
                            decide = Some(false);
                        }
                    },
                );
                if decide.is_none() {
                    if escape {
                        decide = Some(false);
                    } else if enter || space {
                        decide = Some(self.choice_index == 0);
                    }
                }
                if let Some(accepted) = decide {
                    if accepted {
                        let favor_delta = match action {
                            Action::Donate => config.donate_favor,
                            Action::Compose => config.compose_favor,
                        };
                        match selection.confirm(action, state, data, config) {
                            Ok(()) => {
                                frame.cue = Some("wa010");
                                self.favor_popup = Some(format!(
                                    "{}{} {}",
                                    self.labels.roles[self.group - 1],
                                    self.labels.favor_gain,
                                    favor_delta
                                ));
                                if action == Action::Compose {
                                    self.result = Some((
                                        recipe_text(&config.composed, key, data),
                                        Portrait::Composed,
                                    ));
                                }
                            }
                            Err(error) => {
                                log::warn!("PAL3A Compose/Donate: {error:#}");
                                self.result = Some(("无法完成操作".into(), Portrait::Greeting));
                            }
                        }
                    }
                    self.pending = None;
                }
            } else {
                log::warn!("PAL3A Compose/Donate: selected recipe disappeared");
                self.pending = None;
            }
            return frame;
        }

        // 6. Top-level interactive controls: companion switcher, 10 recipe slots, Exit.
        if escape {
            self.exit_confirm = true;
            frame.cue = Some("wa001");
            return frame;
        }

        let members: Vec<usize> = (1..GROUPS)
            .filter(|&group| state.party().contains(group as i32))
            .collect();
        let mut switched_group = None;
        if members.len() > 1 {
            if ui.is_key_pressed_no_repeat(UiKey::Q) {
                if let Some(idx) = members
                    .iter()
                    .position(|&g| g == self.carousel.selected_group())
                {
                    switched_group = Some(members[(idx + members.len() - 1) % members.len()]);
                }
            } else if ui.is_key_pressed_no_repeat(UiKey::E) {
                if let Some(idx) = members
                    .iter()
                    .position(|&g| g == self.carousel.selected_group())
                {
                    switched_group = Some(members[(idx + 1) % members.len()]);
                }
            }
        }
        if self.carousel_scene.is_none() {
            with_window(
                ui,
                "##compose_donate_companions",
                pos(16., 68.),
                [512. * scale, 40. * scale],
                false,
                |imm| {
                    for &group in &members {
                        let label = if group == self.group {
                            format!("[{}]", self.labels.roles[group - 1])
                        } else {
                            self.labels.roles[group - 1].clone()
                        };
                        if imm.button(&format!("##companion_{group}"), &label)
                            && group != self.group
                        {
                            switched_group = Some(group);
                        }
                        imm.same_line();
                    }
                    if imm.button("##compose_donate_leave", "离开") {
                        self.exit_confirm = true;
                        frame.cue = Some("wa001");
                    }
                },
            );
        }
        // Retail right-drag on carousel tilts camera pitch in [-86°, -15°] (0x521cbb..0x521d37).
        if ui.is_mouse_down(UiMouseButton::Right) {
            let input = ui.frame_input();
            let [mx, my] = [input.pointer.x, input.pointer.y];
            let [_, mid_t] = pos(0., 58.);
            let [_, mid_b] = pos(0., 450.);
            if (mid_t..mid_b).contains(&my) && (origin[0]..origin[0] + 800. * scale).contains(&mx) {
                self.carousel.drag_pitch(ui.mouse_delta()[1]);
            }
        }
        if let Some(group) = switched_group {
            self.carousel.select_group(group);
            if !self.carousel.is_rotating() && group != self.group {
                self.select_group(group, data, state);
                frame.cue = Some(GREETING_CUE);
            }
            return frame;
        }
        if self.carousel.is_rotating() {
            return frame;
        }

        // Keyboard slot cycling (Tab / Left / Right, native 0x51ff00..0x5200ee).
        let visible_slots: Vec<usize> = (0..SLOTS)
            .filter(|&slot| {
                Selection {
                    group: self.group,
                    slot,
                }
                .slot_visual(state, data)
                    != SlotVisual::Hidden
            })
            .collect();
        if !visible_slots.is_empty() {
            if ui.is_key_pressed_no_repeat(UiKey::Tab)
                || ui.is_key_pressed_no_repeat(UiKey::RightArrow)
            {
                self.focused_slot = Some(match self.focused_slot {
                    Some(cur) => visible_slots
                        .iter()
                        .copied()
                        .find(|&s| s > cur)
                        .unwrap_or(visible_slots[0]),
                    None => visible_slots[0],
                });
            } else if ui.is_key_pressed_no_repeat(UiKey::LeftArrow) {
                self.focused_slot = Some(match self.focused_slot {
                    Some(cur) => visible_slots
                        .iter()
                        .rev()
                        .copied()
                        .find(|&s| s < cur)
                        .unwrap_or(*visible_slots.last().unwrap()),
                    None => *visible_slots.last().unwrap(),
                });
            } else if (enter || space)
                && let Some(slot) = self.focused_slot
            {
                frame.cue = self.activate_slot(slot, data, state);
                return frame;
            }
        }

        // Mouse click on top strip or 3D companion carousel.
        if left_click {
            let pointer = ui.frame_input().pointer;
            let [mx, my] = [pointer.x, pointer.y];
            let [strip_l, strip_t] = pos(0., 0.);
            let [strip_r, strip_b] = pos(740., 58.);
            let [_, mid_b] = pos(0., 450.);
            if let Some(slot) = self.hovered_slot {
                frame.cue = self.activate_slot(slot, data, state);
            } else if (strip_l..strip_r).contains(&mx) && (strip_t..strip_b).contains(&my) {
                self.selection = None;
                self.focused_slot = None;
                self.greeting_index = (self.greeting_index + 1) % 4;
                frame.cue = Some(GREETING_CUE);
            } else if (strip_b..mid_b).contains(&my)
                && (origin[0]..origin[0] + 800. * scale).contains(&mx)
                && let Some(picked) = self
                    .carousel
                    .pick_companion([(mx - origin[0]) / scale, (my - origin[1]) / scale])
                && picked != self.group
            {
                self.carousel.select_group(picked);
                if !self.carousel.is_rotating() {
                    self.select_group(picked, data, state);
                    frame.cue = Some(GREETING_CUE);
                }
            }
        }
        frame
    }
}

fn recipe_text(
    text: &str,
    key: &fileformats::pal3::gdb::ItemDefinition,
    data: &StatsData,
) -> String {
    let Some(recipe) = key.compose_donate else {
        return text.into();
    };
    let name = |id| data.item(id).map_or("?", |item| item.name.as_str());
    text.replace("\\k", &key.name)
        .replace("\\m", name(recipe.material))
        .replace("\\c", name(recipe.output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;
    use imgui::Key;

    fn test_ui() -> UiManager {
        let ui = UiManager::new_headless();
        ui.prepare_headless_frame([800., 600.]);
        ui
    }

    fn update_frame(
        ui: &UiManager,
        session: &mut Session,
        data: &StatsData,
        state: &mut PersistentState,
    ) -> Frame {
        let result = std::cell::RefCell::new(None);
        ui.update(0., |_| {
            *result.borrow_mut() = Some(session.update(ui, data, state));
        });
        result.into_inner().unwrap()
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_compose_donate_art_resolves() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let manifest = vfs
            .read_to_end("/basedata/basedata/ui/UIArtist.plug")
            .unwrap();
        let atlas = crate::openpal3::loaders::pos::parse(&manifest);
        for (name, width, height) in [
            ("hcdb", 800, 58),
            ("sub_exit0", 60, 64),
            ("sub_exit1", 60, 64),
            ("sub_exit2", 60, 64),
            ("hc1", 54, 55),
            ("hc2", 54, 55),
            ("hc3", 54, 55),
            ("hc4", 54, 55),
            ("hc5", 54, 55),
            ("hc7", 77, 63),
            ("hc8", 77, 63),
        ] {
            let path = format!("ui/subgame/zshc/{name}.tga");
            if let Some(entry) = atlas.get(&path) {
                assert_eq!((entry.w, entry.h), (width, height), "{name}");
                let page = format!("/basedata/basedata/ui/UILib/{}", entry.lib);
                assert!(
                    vfs.read_to_end(&page)
                        .or_else(
                            |_| vfs.read_to_end(std::path::Path::new(&page).with_extension("dds"))
                        )
                        .is_ok(),
                    "{page}"
                );
            } else {
                let bytes = vfs
                    .read_to_end(format!("/basedata/basedata/{path}"))
                    .unwrap_or_else(|e| panic!("missing {path} in atlas and VFS: {e}"));
                let img =
                    image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
                assert_eq!((img.width(), img.height()), (width, height), "{name}");
            }
        }
        // Retail 0x51fd1d / 0x5206b0 reference hc9.tga, bigbk.tga, and selbk.tga which are absent
        // from shipped PAL3A; load_art falls back to hc2.tga, ui/flex/dlg.tga, and DlgBackground.tga.
        assert!(
            vfs.read_to_end("/basedata/basedata/ui/flex/dlg.tga")
                .is_ok(),
            "missing /basedata/basedata/ui/flex/dlg.tga"
        );
        assert!(
            atlas
                .get("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga")
                .is_some()
                || vfs
                    .read_to_end(
                        "/basedata/basedata/UI/GameMainUI/MUIDialog/Normal/DlgBackground.tga"
                    )
                    .is_ok(),
            "missing DlgBackground.tga"
        );
        let labels = UiLabels::load(&vfs);
        assert_eq!(labels.roles, ["温慧", "王蓬絮", "星璇", "雷元戈"]);
        assert_eq!(labels.favor_gain, "好感度上升");
        assert_eq!(labels.exit_prompt, "是否离开赠送合成系统？");
        let config = RoleConfig::load_all(&vfs).unwrap();
        assert!(
            config[0].portraits[Portrait::LowFavor as usize]
                .eq_ignore_ascii_case("role/102/102E.tga")
        );
        for name in config.iter().flat_map(|role| &role.portraits) {
            let bytes = vfs
                .read_to_end(format!("/basedata/basedata/{name}"))
                .unwrap();
            let portrait =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
            assert_eq!((portrait.width(), portrait.height()), (256, 512), "{name}");
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_compose_donate_title_requires_all_confirmed_recipes_across_saves() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let base = "/basedata/basedata";
        let bytes = vfs
            .read_to_end(format!("{base}/cbdata/PAL3A_Softstar.gdb"))
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk(format!("{base}/datascript/combat.ini"))
            .unwrap();
        let mut data = StatsData::load_for_game(&bytes, &combat, GameType::PAL3A).unwrap();
        let names = vfs
            .read_to_end_from_gbk(format!("{base}/datascript/NameSys.txt"))
            .unwrap();
        data.load_status_title_thresholds(&names).unwrap();
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.set_global(G_STORY, 60100);
        let mut counts = [0; GROUPS];
        for item in data.items().filter(|item| item.compose_donate.is_some()) {
            let recipe = item.compose_donate.unwrap();
            counts[recipe.group as usize] += 1;
            state.inventory_mut().add_stack(item.id, 1);
            state.inventory_mut().add_stack(recipe.output, 1);
        }
        assert_eq!(counts, [0, 10, 10, 10, 10]);
        for group in 1..GROUPS {
            state.party_mut().set_in_team(group as i32, true);
        }

        let imgui = test_ui();
        let mut session = Session::open(&vfs, &data, &mut state).unwrap();
        for group in 1..GROUPS {
            session.select_group(group, &data, &mut state);
            assert_eq!(session.portrait(&data, &state), Portrait::Greeting);
            for slot in 0..SLOTS {
                let selection = Selection { group, slot };
                let (_, key) = selection.recipe(&state, &data).unwrap();
                let recipe = key.compose_donate.unwrap();
                assert!(
                    selection
                        .confirm(
                            Action::Compose,
                            &mut state,
                            &data,
                            &session.config[group - 1]
                        )
                        .is_err()
                );
                let old_favor = state.favor(group as i32);
                if group == 1 && slot == 0 {
                    session.selection = Some(selection);
                    assert_eq!(session.portrait(&data, &state), Portrait::Donate);
                    session.pending = Some((selection, Action::Donate));
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Enter, true);
                    let frame = update_frame(&imgui, &mut session, &data, &mut state);
                    assert!(!frame.close);
                    assert_eq!(frame.cue, Some("wa010"));
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Enter, false);
                    let idle = update_frame(&imgui, &mut session, &data, &mut state);
                    assert_eq!(idle.cue, None);
                    assert!(session.favor_popup.is_some());
                    assert_eq!(session.portrait(&data, &state), Portrait::MissingMaterial);
                    // Dismiss the retail favor-gain popup (+0x9af0) with Space.
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Space, true);
                    update_frame(&imgui, &mut session, &data, &mut state);
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Space, false);
                    assert!(session.favor_popup.is_none());
                } else {
                    selection
                        .confirm(
                            Action::Donate,
                            &mut state,
                            &data,
                            &session.config[group - 1],
                        )
                        .unwrap();
                }
                assert_eq!(state.favor(group as i32), old_favor + 5);
                assert_eq!(state.inventory().quantity(key.id), 1);
                assert_eq!(selection.available(&state, &data), None);
                assert_eq!(state.inventory().quantity(recipe.output), 1);
            }
        }
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 0);

        let reload = |state: &PersistentState| -> PersistentState {
            serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap()
        };
        state = reload(&state);
        for group in 1..GROUPS {
            for slot in 0..SLOTS {
                let selection = Selection { group, slot };
                let (_, key) = selection.recipe(&state, &data).unwrap();
                let recipe = key.compose_donate.unwrap();
                assert!(state.compose_donate().0[group][slot].donated);
                let current = state.favor(group as i32);
                if recipe.required_favor > 0 {
                    state.add_favor(group as i32, recipe.required_favor as i32 - 1 - current);
                    state.inventory_mut().add_stack(recipe.material, 2);
                    assert_eq!(selection.available(&state, &data), None);
                    state.add_favor(group as i32, 1);
                } else {
                    state.inventory_mut().add_stack(recipe.material, 2);
                }
                assert_eq!(selection.available(&state, &data), Some(Action::Compose));
                let materials = state.inventory().quantity(recipe.material);
                if group == 4 && slot == 9 {
                    session.pending = Some((selection, Action::Compose));
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Escape, true);
                    let cancelled = update_frame(&imgui, &mut session, &data, &mut state);
                    assert!(!cancelled.close);
                    assert_eq!(cancelled.cue, None);
                    assert!(session.pending.is_none());
                    assert_eq!(state.inventory().quantity(recipe.material), materials);

                    state = reload(&state);
                    state.award_status_titles(&data);
                    assert_eq!(state.inventory().quantity(6622), 0);
                    session.pending = Some((selection, Action::Compose));
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Escape, false);
                    imgui
                        .imgui_context()
                        .context_mut()
                        .io_mut()
                        .add_key_event(Key::Enter, true);
                    let confirmed = update_frame(&imgui, &mut session, &data, &mut state);
                    assert!(!confirmed.close);
                    assert_eq!(confirmed.cue, Some("wa010"));
                    assert_eq!(session.portrait(&data, &state), Portrait::Composed);
                    let result = update_frame(&imgui, &mut session, &data, &mut state);
                    assert_eq!(result.cue, None);
                } else {
                    selection
                        .confirm(
                            Action::Compose,
                            &mut state,
                            &data,
                            &session.config[group - 1],
                        )
                        .unwrap();
                }
                assert_eq!(state.inventory().quantity(recipe.material), materials - 1);
                assert_eq!(state.inventory().quantity(recipe.output), 2);
                assert_eq!(
                    selection.available(&state, &data),
                    (group >= 3).then_some(Action::Compose)
                );
            }
        }
        assert_eq!(state.inventory().quantity(6622), 0);
        state = reload(&state);
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 1);
        state = reload(&state);
        state.award_status_titles(&data);
        assert_eq!(state.inventory().quantity(6622), 1);

        // Retail 0x40dfa1..0x40dfaf: completion carryover discards the 0x190-byte Compose/Donate
        // table (0xc10ce8) while preserving carried bag items and already-earned title 6622.
        let mut ng_plus = PersistentState::new(GameType::PAL3A.app_name().into());
        ng_plus.apply_completion_save(state.completion_save(&data).unwrap());
        assert!(!ng_plus.compose_donate().completed_title());
        assert!(
            ng_plus.compose_donate().0[1..]
                .iter()
                .flatten()
                .all(|record| record.item.is_none() && !record.donated && !record.composed)
        );
        assert_eq!(ng_plus.inventory().quantity(6622), 1);
    }

    #[test]
    fn slot_visual_and_exit_confirm_match_retail_rules() {
        // Synthetic check for exit confirmation modal flow without requiring PAL3A assets.
        let config = RoleConfig::parse_all(
            "Begin, sec1\nADDINTIMACY_DONATE $5&\nADDINTIMACY_COMPOSE $10&\n\
             LANG1 $g1&\nLANG2 $g2&\nLANG3 $g3&\nLANG4 $g4&\n\
             HASKEY $hk&\nHASKEY_YES $y&\nHASKEY_NO $n&\n\
             CANCOMPOSE $cc&\nCANCOMPOSE_YES $y&\nCANCOMPOSE_NO $n&\n\
             NOSOURCE $ns&\nNOINTIMACY $nf&\nCOMPOSED $cm&\n\
             NONE_PIC $a&\nHASKEY_PIC $b&\nNOSOURCE_PIC $c&\nNOINTIMACY_PIC $d&\n\
             CANCOMPOSE_PIC $e&\nCOMPOSED_PIC $f&\nEnd\n\
             Begin, sec2\nADDINTIMACY_DONATE $5&\nADDINTIMACY_COMPOSE $10&\n\
             LANG1 $g1&\nHASKEY $hk&\nHASKEY_YES $y&\nHASKEY_NO $n&\n\
             CANCOMPOSE $cc&\nCANCOMPOSE_YES $y&\nCANCOMPOSE_NO $n&\n\
             NOSOURCE $ns&\nNOINTIMACY $nf&\nCOMPOSED $cm&\n\
             NONE_PIC $a&\nHASKEY_PIC $b&\nNOSOURCE_PIC $c&\nNOINTIMACY_PIC $d&\n\
             CANCOMPOSE_PIC $e&\nCOMPOSED_PIC $f&\nEnd\n\
             Begin, sec3\nADDINTIMACY_DONATE $5&\nADDINTIMACY_COMPOSE $10&\n\
             LANG1 $g1&\nHASKEY $hk&\nHASKEY_YES $y&\nHASKEY_NO $n&\n\
             CANCOMPOSE $cc&\nCANCOMPOSE_YES $y&\nCANCOMPOSE_NO $n&\n\
             NOSOURCE $ns&\nNOINTIMACY $nf&\nCOMPOSED $cm&\n\
             NONE_PIC $a&\nHASKEY_PIC $b&\nNOSOURCE_PIC $c&\nNOINTIMACY_PIC $d&\n\
             CANCOMPOSE_PIC $e&\nCOMPOSED_PIC $f&\nEnd\n\
             Begin, sec4\nADDINTIMACY_DONATE $5&\nADDINTIMACY_COMPOSE $10&\n\
             LANG1 $g1&\nHASKEY $hk&\nHASKEY_YES $y&\nHASKEY_NO $n&\n\
             CANCOMPOSE $cc&\nCANCOMPOSE_YES $y&\nCANCOMPOSE_NO $n&\n\
             NOSOURCE $ns&\nNOINTIMACY $nf&\nCOMPOSED $cm&\n\
             NONE_PIC $a&\nHASKEY_PIC $b&\nNOSOURCE_PIC $c&\nNOINTIMACY_PIC $d&\n\
             CANCOMPOSE_PIC $e&\nCOMPOSED_PIC $f&\nEnd\n",
        )
        .unwrap();
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        state.party_mut().set_in_team(1, true);
        let mut gdb = vec![0u8; 0xa0];
        let magic = b"__PAL(Softstar_Ltd: Cool_J)_GameDataBase_OutFile__";
        gdb[..magic.len()].copy_from_slice(magic);
        for off in [0x80usize, 0x88, 0x90, 0x98] {
            gdb[off..off + 4].copy_from_slice(&0xa0u32.to_le_bytes());
        }
        let ini: String = std::iter::once("[Level]\n".to_owned())
            .chain((1..=99).map(|level| format!("{level}={}\n", (level - 1) * 100)))
            .collect();
        let data = StatsData::load_for_game(&gdb, &ini, GameType::PAL3A).unwrap();
        let mut session = Session {
            config,
            labels: UiLabels {
                roles: [
                    "温慧".into(),
                    "王蓬絮".into(),
                    "星璇".into(),
                    "雷元戈".into(),
                ],
                favor_gain: "好感度提高".into(),
                exit_prompt: "是否离开？".into(),
            },
            group: 1,
            greeting_index: 0,
            selection: None,
            hovered_slot: None,
            focused_slot: None,
            pending: None,
            choice_index: 0,
            result: None,
            favor_popup: None,
            exit_confirm: false,
            exit_requested: false,
            strip: None,
            slot_icons: Default::default(),
            slot_frames: Default::default(),
            exit: Default::default(),
            dialog_bg: None,
            choice_bg: None,
            modal_bg: None,
            yes_btn: Default::default(),
            no_btn: Default::default(),
            modal_yes_pressed: false,
            modal_no_pressed: false,
            modal_yes_clicked: false,
            modal_no_clicked: false,
            exit_pressed: false,
            portraits: HashMap::new(),
            carousel: CarouselState::new(&state, 1),
            carousel_scene: None,
        };
        let imgui = test_ui();

        // Escape opens retail exit confirmation modal (+0xa5c0) instead of closing immediately.
        imgui
            .imgui_context()
            .context_mut()
            .io_mut()
            .add_key_event(Key::Escape, true);
        let prompt = update_frame(&imgui, &mut session, &data, &mut state);
        assert!(!prompt.close);
        assert!(session.exit_confirm);
        assert_eq!(prompt.cue, Some("wa001"));

        // Releasing Escape and pressing Escape again cancels exit confirmation.
        imgui
            .imgui_context()
            .context_mut()
            .io_mut()
            .add_key_event(Key::Escape, false);
        update_frame(&imgui, &mut session, &data, &mut state);
        imgui
            .imgui_context()
            .context_mut()
            .io_mut()
            .add_key_event(Key::Escape, true);
        let cancel = update_frame(&imgui, &mut session, &data, &mut state);
        assert!(!cancel.close);
        assert!(!session.exit_confirm);

        // Requesting exit via Sub_Exit then confirming with Enter closes the session.
        imgui
            .imgui_context()
            .context_mut()
            .io_mut()
            .add_key_event(Key::Escape, false);
        session.exit_requested = true;
        let reopened = update_frame(&imgui, &mut session, &data, &mut state);
        assert!(!reopened.close);
        assert!(session.exit_confirm);
        imgui
            .imgui_context()
            .context_mut()
            .io_mut()
            .add_key_event(Key::Enter, true);
        let closed = update_frame(&imgui, &mut session, &data, &mut state);
        assert!(closed.close);
    }
}
