use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::StoreExt;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::{
    GameType,
    openpal3::{asset_manager::AssetManager, loaders::stats::StatsData},
};

use super::{
    battle::BattleState,
    ending_ui::bitmap_uv,
    party_hud::{self, PartyHud},
    timeline::ACTOR_SLOTS,
    timeline_hud::{self, TimelineMarker},
    trial_result::{ResultArtwork, TrialResultUi},
};

struct HudArtwork {
    panels: [ComRc<ISprite>; 2],
    names: [ComRc<ISprite>; 5],
    bars: [ComRc<ISprite>; 4],
    sword: [ComRc<ISprite>; 2],
    number: ComRc<ISprite>,
    statuses: [ComRc<ISprite>; 6],
}

struct TimelineArtwork {
    background: ComRc<ISprite>,
    markers: HashMap<String, ComRc<ISprite>>,
}

struct SpellArtwork {
    panel: ComRc<ISprite>,
    tabs: [[ComRc<ISprite>; 2]; 6],
    scroll: [ComRc<ISprite>; 10],
    selection: ComRc<ISprite>,
}

pub(super) const COMMANDS: [(&str, [f32; 4]); 9] = [
    ("attack", [53., 156., 99., 202.]),
    ("skill", [57., 97., 103., 143.]),
    ("magic", [2., 153., 48., 199.]),
    ("item", [56., 208., 102., 254.]),
    ("lineup", [19., 192., 65., 238.]),
    ("ai", [19., 121., 65., 167.]),
    ("flee", [90., 192., 136., 238.]),
    ("protect", [90., 121., 136., 167.]),
    ("defence", [111., 153., 157., 199.]),
];

pub(crate) struct BattleUiSkin {
    background: ComRc<ISprite>,
    buttons: [[ComRc<ISprite>; 4]; 9],
    portraits: [ComRc<ISprite>; 5],
    hud: HudArtwork,
    timeline: TimelineArtwork,
    spells: SpellArtwork,
    textures: Rc<RefCell<dyn TextureResolver>>,
    result: Rc<ResultArtwork>,
    stats: Rc<StatsData>,
}

impl BattleUiSkin {
    pub(crate) fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        textures: Rc<RefCell<dyn TextureResolver>>,
    ) -> Result<Self> {
        if assets.game() != GameType::PAL3 {
            bail!("Native combat artwork is only verified for PAL3");
        }
        let load_base = |path: &str| {
            let bytes = assets
                .vfs()
                .read_to_end(format!("/basedata/basedata/{path}.tga"))
                .with_context(|| format!("Cannot read combat artwork {path}"))?;
            let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .with_context(|| format!("Cannot decode combat artwork {path}"))?
                .to_rgba8();
            uploader
                .upload(rgba.to_vec(), rgba.width(), rgba.height())
                .with_context(|| format!("Cannot upload combat artwork {path}"))
        };
        let load = |path: &str| load_base(&format!("ui/combat/{path}"));
        let mut buttons = Vec::new();
        for (name, _) in COMMANDS {
            let states = (0..4)
                .map(|state| load(&format!("control/{name}{state}")))
                .collect::<Result<Vec<_>>>()?;
            buttons.push(states.try_into().ok().unwrap());
        }
        let roles = ["Jingtian", "Xuejian", "Longkui", "Zixuan", "Changqing"];
        let portraits = roles
            .into_iter()
            .map(|name| load(&format!("state/{name}")))
            .collect::<Result<Vec<_>>>()?;
        let mut markers = HashMap::new();
        for entry in assets
            .vfs()
            .entries("/basedata/basedata/ui/combat/attacksequen")?
        {
            let entry = entry?;
            let path = Path::new(&entry.name);
            if !path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("tga"))
            {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("Invalid timeline artwork name")?;
            markers.insert(
                name.to_ascii_lowercase(),
                load(&format!("AttackSequen/{name}"))?,
            );
        }
        let timeline = TimelineArtwork {
            background: markers
                .remove("back")
                .context("Missing native timeline background")?,
            markers,
        };
        Ok(Self {
            spells: SpellArtwork {
                panel: load("control/MagicList/MagicPanel")?,
                selection: load("control/itemlist/selpic")?,
                scroll: (0..10)
                    .map(|index| load(&format!("control/ScrollBar/scrollbar{index}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                tabs: super::spell_selection::TABS
                    .iter()
                    .map(|name| {
                        Ok([
                            load(&format!("control/MagicList/{name}0"))?,
                            load(&format!("control/MagicList/{name}1"))?,
                        ])
                    })
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            stats: assets.stats_data(),
            timeline,
            hud: HudArtwork {
                panels: [load("state/StatePanel0")?, load("state/StatePanel")?],
                names: roles
                    .into_iter()
                    .map(|name| load(&format!("state/{name}Name")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                bars: [
                    load("state/ProgBar")?,
                    load("state/ProgBar_HP")?,
                    load("state/ProgBar_GP")?,
                    load("state/ProgBar_MP")?,
                ],
                sword: [load("state/swordbar")?, load("state/sword")?],
                number: load_base("gbdata/number")?,
                statuses: party_hud::STATUS_ART
                    .iter()
                    .map(|(_, name, _)| load(&format!("state/specstate/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            result: Rc::new(ResultArtwork::load(assets, uploader, textures.clone())?),
            background: load("control/back")?,
            buttons: buttons.try_into().ok().unwrap(),
            portraits: portraits.try_into().ok().unwrap(),
            textures,
        })
    }

    pub(super) fn result_presentation(&self) -> TrialResultUi {
        self.result.presentation()
    }

    pub(super) fn role_name(&self, role: u32) -> Option<&str> {
        self.stats.combat_role(role).map(|role| role.name.as_str())
    }

    pub(super) fn spell_panel(&self, ui: &imgui::Ui, scale: f32, selected: usize) -> Option<usize> {
        let origin = ui.window_pos();
        self.image(
            ui,
            &self.spells.panel,
            [
                origin[0],
                origin[1],
                origin[0] + 249. * scale,
                origin[1] + 206. * scale,
            ],
            [249., 206.],
            u32::MAX,
        );
        let mut clicked = None;
        for (tab, name) in super::spell_selection::TABS.iter().enumerate() {
            let x = 40. + tab as f32 * 32.;
            self.image(
                ui,
                &self.spells.tabs[tab][usize::from(tab == selected)],
                [
                    origin[0] + x * scale,
                    origin[1] + 27. * scale,
                    origin[0] + (x + 32.) * scale,
                    origin[1] + 59. * scale,
                ],
                [32., 32.],
                u32::MAX,
            );
            ui.set_cursor_pos([x * scale, 27. * scale]);
            if ui.invisible_button(format!("##spell-tab-{name}"), [32. * scale; 2]) {
                clicked = Some(tab);
            }
        }
        clicked
    }

    pub(super) fn spell_scroll(&self, ui: &imgui::Ui, scale: f32, pieces: &[(usize, [i32; 4])]) {
        let origin = ui.window_pos();
        let list = super::spell_selection::LIST;
        for &(image, rect) in pieces {
            self.image(
                ui,
                &self.spells.scroll[image],
                [
                    origin[0] + (list[0] + rect[0] as f32) * scale,
                    origin[1] + (list[1] + rect[1] as f32) * scale,
                    origin[0] + (list[0] + rect[2] as f32) * scale,
                    origin[1] + (list[1] + rect[3] as f32) * scale,
                ],
                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                u32::MAX,
            );
        }
    }

    pub(super) fn spell_selection(&self, ui: &imgui::Ui, scale: f32, row: usize) {
        let origin = ui.window_pos();
        let list = super::spell_selection::LIST;
        let rect = super::spell_selection::selection_rect(row);
        self.image_uv(
            ui,
            &self.spells.selection,
            [
                origin[0] + (list[0] + rect[0]) * scale,
                origin[1] + (list[1] + rect[1]) * scale,
                origin[0] + (list[0] + rect[2]) * scale,
                origin[1] + (list[1] + rect[3]) * scale,
            ],
            [
                0.,
                1. - (rect[3] - rect[1] - 0.5) / self.spells.selection.height() as f32,
                1.,
                1.,
            ],
            u32::from_le_bytes([168, 168, 168, 200]),
        );
    }

    pub(super) fn validate_timeline_models(
        &self,
        battle: &BattleState,
        models: &[String; ACTOR_SLOTS],
    ) -> Result<()> {
        for (slot, model) in models.iter().enumerate() {
            if battle.actor(slot).is_some()
                && !self
                    .timeline
                    .markers
                    .contains_key(&model.to_ascii_lowercase())
            {
                bail!("Missing timeline artwork for actor {slot}: {model}");
            }
        }
        Ok(())
    }

    pub(super) fn timeline(
        &self,
        ui: &imgui::Ui,
        models: &[String; ACTOR_SLOTS],
        markers: &[TimelineMarker],
    ) {
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 native initiative timeline")
            .flags(imgui::WindowFlags::NO_INPUTS)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .bg_alpha(0.)
            .position(origin, imgui::Condition::Always)
            .size([800. * scale, 80. * scale], imgui::Condition::Always)
            .build(|| {
                let image = |sprite, rect: [i32; 4], tint| {
                    self.image(
                        ui,
                        sprite,
                        [
                            origin[0] + rect[0] as f32 * scale,
                            origin[1] + rect[1] as f32 * scale,
                            origin[0] + rect[2] as f32 * scale,
                            origin[1] + rect[3] as f32 * scale,
                        ],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                        rgba_color(tint),
                    );
                };
                image(
                    &self.timeline.background,
                    timeline_hud::BACKGROUND,
                    u32::MAX,
                );
                for marker in markers {
                    if let Some(sprite) = self
                        .timeline
                        .markers
                        .get(&models[marker.slot].to_ascii_lowercase())
                    {
                        image(sprite, marker.rect, marker.tint);
                    }
                }
            });
    }

    pub(super) fn enemy_statuses(
        &self,
        ui: &imgui::Ui,
        actor: &super::battle::PhysicalActor,
        baseline: [i32; 2],
    ) {
        for (index, rect) in super::target_label::status_rects(actor, baseline)
            .into_iter()
            .enumerate()
        {
            let Some(rect) = rect else { continue };
            let sprite = &self.hud.statuses[index];
            let Some(texture) = self
                .textures
                .borrow_mut()
                .resolve(i64::from(sprite.com_id()))
            else {
                continue;
            };
            let uv = bitmap_uv(
                [sprite.width(), sprite.height()],
                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
            );
            ui.get_background_draw_list()
                .add_image(
                    texture,
                    [rect[0] as f32, rect[1] as f32],
                    [rect[2] as f32, rect[3] as f32],
                )
                .uv_min([uv[0], uv[1]])
                .uv_max([uv[2], uv[3]])
                .build();
        }
    }

    fn image(
        &self,
        ui: &imgui::Ui,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        size: [f32; 2],
        tint: u32,
    ) {
        let uv = bitmap_uv([sprite.width(), sprite.height()], size);
        self.image_uv(ui, sprite, rect, uv, tint);
    }

    fn image_uv(
        &self,
        ui: &imgui::Ui,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: u32,
    ) {
        let Some(texture) = self
            .textures
            .borrow_mut()
            .resolve(i64::from(sprite.com_id()))
        else {
            return;
        };
        ui.get_window_draw_list()
            .add_image(texture, [rect[0], rect[1]], [rect[2], rect[3]])
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .col(tint)
            .build();
    }

    pub(super) fn party(
        &self,
        ui: &imgui::Ui,
        hud: &PartyHud,
        battle: &BattleState,
        enabled: [bool; 5],
    ) -> Option<usize> {
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let mut selected = None;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 native party resources")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .bg_alpha(0.)
            .position(
                [origin[0], origin[1] + 491. * scale],
                imgui::Condition::Always,
            )
            .size([800. * scale, 109. * scale], imgui::Condition::Always)
            .build(|| {
                let image = |sprite: &ComRc<ISprite>, rect: [f32; 4], tint| {
                    self.image(
                        ui,
                        sprite,
                        screen(rect),
                        [rect[2] - rect[0], rect[3] - rect[1]],
                        tint,
                    );
                };
                let gauge_image = |sprite: &ComRc<ISprite>, rect: [i32; 4]| {
                    if rect[0] != rect[2] && rect[1] != rect[3] {
                        image(
                            sprite,
                            [
                                rect[0] as f32 + 0.5,
                                rect[1] as f32,
                                rect[2] as f32 + 0.5,
                                rect[3] as f32,
                            ],
                            u32::MAX,
                        );
                    }
                };
                for slot in 0..hud.rows.len() {
                    image(
                        &self.hud.panels[usize::from(slot != 0)],
                        party_hud::panel_rect(slot).map(|v| v as f32),
                        u32::MAX,
                    );
                }
                for (slot, row) in hud.rows.iter().enumerate() {
                    let Some(actor) = battle.actor(row.role) else {
                        continue;
                    };
                    let color = if actor.vitals.current.hp <= 0 {
                        0xff505050
                    } else {
                        [
                            (2, 0xff399aad),
                            (3, 0xffde7531),
                            (1, 0xffa466ea),
                            (0, 0xff52b66b),
                            (4, 0xffd6ae5a),
                        ]
                        .into_iter()
                        .find_map(|(index, color)| actor.poison.active[index].then_some(color))
                        .unwrap_or(u32::MAX)
                    };
                    let rect = party_hud::portrait_rect(slot);
                    image(
                        &self.portraits[row.role],
                        rect.map(|v| v as f32),
                        rgba_color(color),
                    );
                    image(
                        &self.hud.names[row.role],
                        party_hud::name_rect(slot).map(|v| v as f32),
                        u32::MAX,
                    );
                    for (resource, gauge) in row.gauges.iter().enumerate() {
                        let rect = party_hud::gauge_rect(slot, resource);
                        gauge_image(&self.hud.bars[0], rect);
                        gauge_image(&self.hud.bars[resource + 1], gauge.fill_rect(rect, false));
                        let [x, y] = party_hud::number_position(slot, resource);
                        for (index, digit) in
                            gauge.displayed_value().to_string().bytes().enumerate()
                        {
                            let digit = i32::from(digit) - i32::from(b'0');
                            let column = (digit % 4) as f32;
                            let row = (digit / 4) as f32;
                            let x = x + index as f32 * 12.;
                            self.image_uv(
                                ui,
                                &self.hud.number,
                                screen([x, y - 15.6, x + 12., y]),
                                [column / 4., row / 3., (column + 1.) / 4., (row + 1.) / 3.],
                                rgba_color([0xffa0bcfa, 0xfffbe0a2, 0xfffaa8d5][resource]),
                            );
                        }
                    }
                    if row.role == 0 {
                        let rect = [12, 508, 42, 594];
                        gauge_image(&self.hud.sword[0], rect);
                        gauge_image(&self.hud.sword[1], hud.sword.fill_rect(rect, true));
                    }
                    ui.set_cursor_screen_pos([
                        origin[0] + rect[0] as f32 * scale,
                        origin[1] + rect[1] as f32 * scale,
                    ]);
                    let _disabled = ui.begin_disabled(!enabled[row.role]);
                    if ui.invisible_button(
                        format!("##battle-role-{}", row.role),
                        [64. * scale, 82. * scale],
                    ) {
                        selected = Some(row.role);
                    }
                    if ui.is_item_hovered_with_flags(imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                        let current = actor.vitals.current;
                        let maximum = actor.vitals.maximum;
                        ui.tooltip_text(format!(
                            "HP {}/{}  Qi {}/{}  MP {}/{}\n{}",
                            current.hp,
                            maximum.hp,
                            current.qi,
                            maximum.qi,
                            current.mp,
                            maximum.mp,
                            if enabled[row.role] {
                                "Ready"
                            } else {
                                "Not ready"
                            },
                        ));
                    }
                }
                for (slot, row) in hud.rows.iter().enumerate() {
                    let Some(actor) = battle.actor(row.role) else {
                        continue;
                    };
                    for (index, active) in party_hud::status_icons(actor).into_iter().enumerate() {
                        if active {
                            image(
                                &self.hud.statuses[index],
                                party_hud::status_rect(slot, index).map(|v| v as f32),
                                hud.status_tint,
                            );
                        }
                    }
                }
            });
        selected
    }

    /// Original 0x5196c0 child rectangles; viewport anchoring remains provisional.
    pub(super) fn commands(&self, ui: &imgui::Ui, enabled: [bool; 9], scale: f32) -> Option<usize> {
        let origin = ui.cursor_screen_pos();
        self.image(
            ui,
            &self.background,
            [
                origin[0],
                origin[1],
                origin[0] + 256. * scale,
                origin[1] + 256. * scale,
            ],
            [256., 256.],
            u32::MAX,
        );
        let mut chosen = None;
        for (index, ((name, rect), enabled)) in COMMANDS.iter().zip(enabled).enumerate() {
            ui.set_cursor_screen_pos([origin[0] + rect[0] * scale, origin[1] + rect[1] * scale]);
            let _disabled = ui.begin_disabled(!enabled);
            if ui.invisible_button(
                format!("##battle-command-{name}"),
                [(rect[2] - rect[0]) * scale, (rect[3] - rect[1]) * scale],
            ) {
                chosen = Some(index);
            }
            let hovered =
                ui.is_item_hovered_with_flags(imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED);
            let state = if !enabled {
                3
            } else if ui.is_item_active() {
                2
            } else if hovered {
                1
            } else {
                0
            };
            self.image(
                ui,
                &self.buttons[index][state],
                [
                    origin[0] + rect[0] * scale,
                    origin[1] + rect[1] * scale,
                    origin[0] + rect[2] * scale,
                    origin[1] + rect[3] * scale,
                ],
                [rect[2] - rect[0], rect[3] - rect[1]],
                u32::MAX,
            );
            if hovered && !enabled {
                ui.tooltip_text("Unavailable: unsupported command or actor is not ready.");
            }
        }
        chosen
    }
}

fn rgba_color(color: u32) -> u32 {
    (color & 0xff00ff00) | ((color & 0xff) << 16) | ((color >> 16) & 0xff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_enemy_statuses_use_full_viewport_pixels_packed_steps_and_no_party_pulse() {
        use crate::openpal3::{
            combat::{
                battle::{BattleState, PhysicalActor},
                commands::BattleCommands,
                timeline::Opening,
                ui::BattleUi,
            },
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;
        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let skin = Rc::new(skin);
        let mut actor = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        );
        actor.poison.active = [true; 5];
        actor.counter = true;
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            for mask in [63, 63, 10, 0] {
                actor.cannot_evade = mask & 1 != 0;
                actor.double_damage = mask & 2 != 0;
                actor.reflect = mask & 4 != 0;
                actor.physical_barrier = mask & 8 != 0;
                actor.vitals.invulnerable = mask & 16 != 0;
                actor.poison_immune = mask & 32 != 0;
                context.io_mut().delta_time = 10.;
                let baseline = [137, 211];
                skin.enemy_statuses(context.frame(), &actor, baseline);
                let draw = context.render();
                let rects = super::super::target_label::status_rects(&actor, baseline);
                assert_eq!(
                    draw.total_vtx_count,
                    rects.iter().filter(|rect| rect.is_some()).count() as i32 * 4,
                );
                if draw.total_vtx_count == 0 {
                    continue;
                }
                for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                    let mut matches = 0;
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                                continue;
                            };
                            if cmd_params.texture_id.id() != sprite.com_id() as usize {
                                continue;
                            }
                            matches += 1;
                            assert_eq!(count, 6);
                            let rect = rects[index].unwrap();
                            let vertices: Vec<_> = [0, 1, 2, 5]
                                .into_iter()
                                .map(|offset| {
                                    list.vtx_buffer()[cmd_params.vtx_offset
                                        + list.idx_buffer()[cmd_params.idx_offset + offset]
                                            as usize]
                                })
                                .collect();
                            assert!(vertices.iter().map(|v| v.pos).eq([
                                [rect[0] as f32, rect[1] as f32],
                                [rect[2] as f32, rect[1] as f32],
                                [rect[2] as f32, rect[3] as f32],
                                [rect[0] as f32, rect[3] as f32],
                            ]));
                            let uv = bitmap_uv(
                                [sprite.width(), sprite.height()],
                                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                            );
                            assert!(vertices.iter().map(|v| v.uv).eq([
                                [uv[0], uv[1]],
                                [uv[2], uv[1]],
                                [uv[2], uv[3]],
                                [uv[0], uv[3]],
                            ]));
                            assert!(vertices.iter().all(|v| v.col == [255; 4]));
                        }
                    }
                    assert_eq!(
                        matches,
                        usize::from(rects[index].is_some()),
                        "{size:?} mask{mask} status{index}"
                    );
                }
            }
            let mut party = actor.clone();
            party.poison_immune = true;
            let mut enemy = party.clone();
            enemy.role_id = Some(706);
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(party);
            actors[5] = Some(enemy);
            let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            assert!(panel.select_source(&commands, 0));
            let camera = radiance::scene::Camera::new();
            for stage in 0..4 {
                match stage {
                    1 => assert!(panel.begin_attack(&commands)),
                    2 => assert!(panel.choose_target(&commands, 5)),
                    3 => panel.cancel(),
                    _ => {}
                }
                panel.draw_scene_label(
                    context.frame(),
                    &commands,
                    &camera,
                    if stage == 0 { 0 } else { 5 },
                    radiance::math::Vec3::new(0., 90., -400.),
                );
                let draw = context.render();
                let mut icons = 0;
                if draw.total_vtx_count != 0 {
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { cmd_params, .. } = command else {
                                continue;
                            };
                            if skin.hud.statuses.iter().any(|sprite| {
                                cmd_params.texture_id.id() == sprite.com_id() as usize
                            }) {
                                icons += 1;
                            }
                        }
                    }
                }
                assert_eq!(icons, usize::from(stage == 1), "{size:?} stage{stage}");
                assert!(commands.ready_actors().any(|slot| slot == 0));
                assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 100);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_TIMELINE_HUD_ORACLE"]
    fn shipped_timeline_draws_native_models_phases_colors_order_and_crop() {
        use crate::openpal3::{
            combat::{battle::PhysicalActor, timeline::Opening, timeline_hud::TimelineHud},
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TIMELINE_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let models =
            std::array::from_fn(|slot| native["models"][slot].as_str().unwrap().to_owned());
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let sprites: Vec<_> = (0..ACTOR_SLOTS)
            .map(|slot| {
                let path = native["identities"][slot]["image"].as_str().unwrap();
                let name = path
                    .rsplit('\\')
                    .next()
                    .unwrap()
                    .strip_suffix(".tga")
                    .unwrap();
                &skin.timeline.markers[&name.to_ascii_lowercase()]
            })
            .collect();
        let actor = || {
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: 0,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.vitals.enabled = true;
            actor
        };
        let positions = native["positions"].as_array().unwrap();
        let pulse = native["pulses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|sample| sample["time"].as_f64() == Some(4.125))
            .unwrap();
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let mut hud = TimelineHud::default();
            let mut battle = BattleState::new(
                std::array::from_fn(|_| Some(actor())),
                Opening::PartyReady,
                1,
                0,
            );
            let mut previous = Vec::new();
            for frame in 0..8 {
                let mut selected = [false; ACTOR_SLOTS];
                let order = &native["orders"][frame.min(5)];
                for slot in order["selected"].as_array().unwrap() {
                    selected[slot.as_u64().unwrap() as usize] = true;
                }
                if frame < 6 {
                    for slot in 0..ACTOR_SLOTS {
                        let case = &positions[(slot + frame) % positions.len()];
                        let progress = case["progress"].as_i64().unwrap() as i32;
                        battle.timeline_mut().set_progress(
                            slot,
                            progress,
                            progress,
                            case["preparing"].as_bool().unwrap(),
                        );
                    }
                }
                if frame == 7 {
                    battle = BattleState::new(
                        std::array::from_fn(|slot| {
                            (slot != 2).then(|| {
                                let mut actor = actor();
                                actor.vitals.enabled = slot != 0;
                                actor.vitals.removed = slot == 1;
                                actor
                            })
                        }),
                        Opening::PartyReady,
                        1,
                        0,
                    );
                }
                let markers = hud.markers(&battle, selected, 4.125);
                context.io_mut().delta_time = 10.;
                skin.timeline(context.frame(), &models, &markers);
                let draw = context.render();
                let mut packets = Vec::new();
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                            continue;
                        };
                        for offset in (0..count).step_by(6) {
                            let vertices = [0, 1, 2, 5].map(|index| {
                                let vertex = list.vtx_buffer()[cmd_params.vtx_offset
                                    + list.idx_buffer()[cmd_params.idx_offset + offset + index]
                                        as usize];
                                (vertex.pos, vertex.uv, vertex.col)
                            });
                            packets.push((
                                cmd_params.texture_id.id(),
                                vertices,
                                cmd_params.clip_rect,
                            ));
                        }
                    }
                }
                let mut expected = vec![(
                    &skin.timeline.background,
                    timeline_hud::BACKGROUND,
                    u32::MAX,
                )];
                for slot in order["order"].as_array().unwrap() {
                    let slot = slot.as_u64().unwrap() as usize;
                    if frame == 7 && slot < 3 {
                        continue;
                    }
                    let rect = if frame == 7 {
                        if slot < 5 {
                            [656, 8, 720, 72]
                        } else {
                            [460, 8, 524, 72]
                        }
                    } else {
                        let rect = &positions[(slot + frame.min(5)) % positions.len()]["markers"]
                            [slot]["rect"];
                        std::array::from_fn(|i| rect[i].as_i64().unwrap() as i32)
                    };
                    let color = if selected[slot] {
                        pulse["colors"][slot].as_u64().unwrap() as u32
                    } else {
                        u32::MAX
                    };
                    expected.push((sprites[slot], rect, color));
                }
                assert_eq!(packets.len(), expected.len(), "frame {frame} at {size:?}");
                for ((texture, vertices, clip), (sprite, rect, color)) in
                    packets.iter().zip(expected)
                {
                    assert_eq!(*texture, sprite.com_id() as usize);
                    let uv = bitmap_uv(
                        [sprite.width(), sprite.height()],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                    );
                    let positions = [
                        [rect[0], rect[1]],
                        [rect[2], rect[1]],
                        [rect[2], rect[3]],
                        [rect[0], rect[3]],
                    ]
                    .map(|pos| {
                        [
                            origin[0] + pos[0] as f32 * scale,
                            origin[1] + pos[1] as f32 * scale,
                        ]
                    });
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    for (index, (pos, actual_uv, tint)) in vertices.iter().enumerate() {
                        assert_eq!(*pos, positions[index]);
                        assert_eq!(*actual_uv, uvs[index]);
                        assert_eq!(
                            *tint,
                            [(color >> 16) as u8, (color >> 8) as u8, color as u8, 255]
                        );
                    }
                    assert!((clip[2] - (origin[0] + 800. * scale)).abs() <= 1.);
                }
                if frame == 6 {
                    assert_eq!(
                        packets, previous,
                        "ImGui wall time must not animate the timeline"
                    );
                }
                previous = packets;
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_status_icons_draw_packed_cropped_and_paused_at_four_viewports() {
        use crate::openpal3::{
            combat::{battle::PhysicalActor, timeline::Opening},
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let actor = || {
            PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: 0,
                    qi: 0,
                    mp: 0,
                },
            )
        };
        let mut roles = std::array::from_fn(|_| None);
        roles[1] = Some(actor());
        let mut active = actor();
        active.cannot_evade = true;
        active.double_damage = true;
        active.reflect = true;
        active.physical_barrier = true;
        active.vitals.invulnerable = true;
        active.poison_immune = true;
        active.vitals.enabled = false;
        roles[4] = Some(active);
        let battle = BattleState::new(roles, Opening::PartyReady, 1, 0);
        let cleared = BattleState::new(
            std::array::from_fn(|role| {
                battle.actor(role).cloned().map(|mut actor| {
                    actor.cannot_evade = false;
                    actor.double_damage = false;
                    actor.reflect = false;
                    actor.physical_barrier = false;
                    actor.vitals.invulnerable = false;
                    actor.poison_immune = false;
                    actor
                })
            }),
            Opening::PartyReady,
            1,
            0,
        );
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut hud = PartyHud::new(&battle).unwrap();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            for (now, visible) in [(4., true), (4., true), (4.125, true), (4.125, false)] {
                let battle = if visible { &battle } else { &cleared };
                hud.advance(battle, 0., now).unwrap();
                context.io_mut().delta_time = 10.;
                assert_eq!(skin.party(context.frame(), &hud, battle, [false; 5]), None);
                let draw = context.render();
                for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                    let rect = party_hud::status_rect(1, index);
                    let positions = [
                        [rect[0], rect[1]],
                        [rect[2], rect[1]],
                        [rect[2], rect[3]],
                        [rect[0], rect[3]],
                    ]
                    .map(|pos| {
                        [
                            origin[0] + pos[0] as f32 * scale,
                            origin[1] + pos[1] as f32 * scale,
                        ]
                    });
                    let uv = bitmap_uv(
                        [sprite.width(), sprite.height()],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                    );
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    let mut matches = 0;
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                                continue;
                            };
                            if cmd_params.texture_id.id() != sprite.com_id() as usize {
                                continue;
                            }
                            matches += 1;
                            assert_eq!(count, 6);
                            let vertices: Vec<_> = [0, 1, 2, 5]
                                .into_iter()
                                .map(|offset| {
                                    list.vtx_buffer()[cmd_params.vtx_offset
                                        + list.idx_buffer()[cmd_params.idx_offset + offset]
                                            as usize]
                                })
                                .collect();
                            assert!(vertices.iter().map(|v| v.pos).eq(positions));
                            assert!(vertices.iter().map(|v| v.uv).eq(uvs));
                            assert!(
                                vertices
                                    .iter()
                                    .all(|v| v.col == hud.status_tint.to_le_bytes())
                            );
                        }
                    }
                    assert_eq!(matches, usize::from(visible), "status {index} at {size:?}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_BATTLE_HUD_ORACLE from local original executable"]
    fn command_rectangles_and_disabled_art_match_original_widget_creation() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BATTLE_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let buttons = native["buttons"].as_array().unwrap();
        assert_eq!(buttons.len(), COMMANDS.len() + 1);
        for ((name, rect), original) in COMMANDS.iter().zip(&buttons[1..]) {
            let path = original["prefix"].as_str().unwrap().replace('\\', "/");
            assert_eq!(path, format!("ui/combat/control/{name}"));
            let original_rect: Vec<_> = original["rect"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap() as f32)
                .collect();
            assert_eq!(rect.as_slice(), original_rect);
            assert_eq!(
                original["disabled"].as_str().unwrap().replace('\\', "/"),
                format!("{path}3.tga"),
            );
        }
    }
}
