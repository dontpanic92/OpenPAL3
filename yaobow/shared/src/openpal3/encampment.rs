use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::{IEntityExt, IScene, ISceneExt, ISceneManager},
    math::Vec3,
    scene::CoreScene,
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::{
    asset_manager::AssetManager,
    comdef::IPal3UiAtlas,
    loaders::stats::StatsData,
    states::{persistent_state::PersistentState, stats::Resource},
};

const JACKPOT_FAVOR: i32 = 10;
pub(crate) const ENCAMPMODEL: &str = "SubGame/Encampment/Encamp_scene/Encamp_scene.pol";
pub(crate) const FLAGS: [&str; 4] = [
    "SubGame/Encampment/EncampFlag/WZ07/WZ07.pol",
    "SubGame/Encampment/EncampFlag/WZ08/WZ08.pol",
    "SubGame/Encampment/EncampFlag/WZ09/WZ09.pol",
    "SubGame/Encampment/EncampFlag/WZ10/WZ10.pol",
];

pub(crate) struct Encampment {
    scene: ComRc<IScene>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    wheel: Wheel,
    sprites: Option<WheelSprites>,
    phase: IntroPhase,
    prompt_age: f32,
    confirm_pressed: bool,
    party_status: Vec<PartyCard>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ResultInput {
    pub enter: bool,
    pub press: Option<[f32; 2]>,
    pub release: Option<[f32; 2]>,
}

pub(crate) struct WheelSprites {
    table: ComRc<ISprite>,
    pointer: ComRc<ISprite>,
    remark: ComRc<ISprite>,
    heads: [ComRc<ISprite>; 5],
    notes: [ComRc<ISprite>; 9],
    prompt: String,
    reward: RewardLabels,
    confirm: Option<ComRc<ISprite>>,
    status: Option<StatusSprites>,
}

const STATUS_ART: [&str; 6] = [
    "BlanceBk",
    "JingText",
    "ShenText",
    "BarBk",
    "JingProgress",
    "ShenProgress",
];

struct StatusSprites {
    art: [ComRc<ISprite>; 6],
    portraits: [Option<ComRc<ISprite>>; 5],
}

struct PartyCard {
    role: i32,
    meters: [Meter; 2],
}

impl PartyCard {
    fn snapshot(state: &PersistentState, data: &StatsData) -> Vec<Self> {
        state
            .party()
            .members()
            .filter_map(|role| {
                let current = state.stats().character(role)?.current();
                let max = state.stats().attributes(role, data)?;
                Some(Self {
                    role,
                    meters: [
                        Meter::new(current.hp, max.hp),
                        Meter::new(current.mp, max.mp),
                    ],
                })
            })
            .collect()
    }
}

struct Meter {
    max: i32,
    target: f32,
    displayed: f32,
    ready: bool,
}

impl Meter {
    const FILL_WIDTH: f32 = 72.;

    fn new(current: i32, max: i32) -> Self {
        let target = if max > 0 {
            current.clamp(0, max) as f32 / max as f32 * Self::FILL_WIDTH
        } else {
            0.
        };
        Self {
            max,
            target,
            displayed: 0.,
            ready: false,
        }
    }

    fn update(&mut self, dt: f32) {
        // PAL3 0x440560 sets the ready flag on the tick *after* reaching the target.
        self.ready = self.displayed == self.target;
        if dt.is_finite() && dt > 0. {
            self.displayed = (self.displayed + 36. * dt).min(self.target);
        }
    }

    fn label(&self) -> String {
        let current =
            (self.displayed / Self::FILL_WIDTH * self.max as f32).round_ties_even() as i32;
        format!("{current}/{}", self.max)
    }
}

struct RewardLabels {
    roles: [String; 5],
    essence: String,
    full: String,
    affection: String,
    recover: String,
    all: String,
}

impl RewardLabels {
    fn parse(language: &str) -> anyhow::Result<Self> {
        let label = |key: &str| -> anyhow::Result<String> {
            language_entry(language, key)
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("Missing PAL3 Encampment {key}"))
        };
        Ok(Self {
            roles: [
                label("Lang064")?,
                label("Lang065")?,
                label("Lang066")?,
                label("Lang067")?,
                label("Lang068")?,
            ],
            essence: label("Lang014")?,
            full: label("Lang154")?,
            affection: label("Lang155")?,
            recover: label("Lang156")?,
            all: label("Lang185")?,
        })
    }

    fn text(&self, role: Option<i32>, reward: i32) -> String {
        let mut text = String::from("\n");
        if let Some(role) = role
            .and_then(|role| usize::try_from(role).ok())
            .filter(|&role| role < self.roles.len())
        {
            if role == 0 || role == 4 {
                text.push_str(&format!("          {}{}\n", self.roles[role], self.full));
            } else {
                text.push_str(&format!(
                    "            {}{}+{JACKPOT_FAVOR}\n",
                    self.roles[role], self.affection
                ));
            }
        }
        text.push_str(&format!(
            "          {}{}{}{reward}%",
            self.all, self.recover, self.essence
        ));
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntroPhase {
    Remark,
    Prompt,
    Wheel,
    Reward,
    Status,
}

impl IntroPhase {
    pub(crate) fn is_result(self) -> bool {
        matches!(self, Self::Reward | Self::Status)
    }
}

struct WheelLayout;

impl WheelLayout {
    const REMARK: [f32; 4] = [125., 172., 675., 428.];
    const PROMPT: [f32; 4] = [250., 200., 550., 328.];
    const PROMPT_TEXT: [f32; 4] = [256., 228., 544., 290.];
    const PROMPT_COLOR: [f32; 4] = [31. / 255., 251. / 255., 1., 1.];
    const TABLE: [f32; 4] = [200., 160., 618., 578.];
    const POINTER: [f32; 4] = [383., 272., 431., 464.];
    const HEADS: [[f32; 4]; 4] = [
        [370., 160., 448., 238.],
        [202., 336., 280., 414.],
        [370., 496., 448., 574.],
        [538., 336., 616., 414.],
    ];
    const CONFIRMATION: [f32; 4] = [246., 245., 554., 354.];

    fn center(rect: [f32; 4]) -> [f32; 2] {
        [(rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5]
    }

    fn hit([left, top, right, bottom]: [f32; 4], [x, y]: [f32; 2]) -> bool {
        x >= left && x < right && y >= top && y < bottom
    }

    fn confirm_button(sprite: Option<&ComRc<ISprite>>) -> [f32; 4] {
        let [x, _] = Self::center(Self::CONFIRMATION);
        let bottom = Self::CONFIRMATION[3] - 6.;
        let (w, h) = sprite.map_or((56., 22.), |sprite| {
            (sprite.width() as f32, sprite.height() as f32)
        });
        [x - w * 0.5, bottom - h, x + w * 0.5, bottom]
    }

    fn note_rects() -> [[f32; 4]; 9] {
        let [left, top, right, bottom] = Self::PROMPT;
        let [x, y] = [left + 32., top + 32.];
        let [end_x, end_y] = [right - 32., bottom - 32.];
        [
            [left, top, x, y],
            [left, end_y, x, bottom],
            [end_x, end_y, right, bottom],
            [end_x, top, right, y],
            [left, y, x, end_y],
            [x, end_y, end_x, bottom],
            [end_x, y, right, end_y],
            [x, top, end_x, y],
            [x, y, end_x, end_y],
        ]
    }
}

impl WheelSprites {
    fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        atlas: Option<&IPal3UiAtlas>,
    ) -> anyhow::Result<Self> {
        let load = |path: &str| -> anyhow::Result<ComRc<ISprite>> {
            let path = format!("/basedata/basedata/{path}");
            let bytes = assets.vfs().read_to_end(&path)?;
            let rgba =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
            uploader
                .upload(rgba.to_vec(), rgba.width(), rgba.height())
                .ok_or_else(|| anyhow::anyhow!("Cannot upload Encampment {path}"))
        };
        let notes = [
            load("UI/Flex/Note0.tga")?,
            load("UI/Flex/Note1.tga")?,
            load("UI/Flex/Note2.tga")?,
            load("UI/Flex/Note3.tga")?,
            load("UI/Flex/Note4.tga")?,
            load("UI/Flex/Note5.tga")?,
            load("UI/Flex/Note6.tga")?,
            load("UI/Flex/Note7.tga")?,
            load("UI/Flex/Note8.tga")?,
        ];
        let language = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map_err(|error| anyhow::anyhow!("Cannot read PAL3 Encampment language: {error}"))?;
        let prompt = language_entry(&language, "Lang380")
            .ok_or_else(|| anyhow::anyhow!("Missing PAL3 Encampment Lang380"))?
            .to_owned();
        let reward = RewardLabels::parse(&language)?;
        let status = match STATUS_ART.map(|name| load(&format!("SubGame/Encampment/{name}.tga"))) {
            [Ok(bg), Ok(hp), Ok(mp), Ok(bar), Ok(hp_fill), Ok(mp_fill)] => Some(StatusSprites {
                art: [bg, hp, mp, bar, hp_fill, mp_fill],
                portraits: std::array::from_fn(|role| {
                    atlas.and_then(|atlas| {
                        atlas.sprite(&format!("ui/GameMainUI/Communal/AttFrameHead{role}.tga"))
                    })
                }),
            }),
            results => {
                for error in results.into_iter().filter_map(Result::err) {
                    log::warn!("Cannot load PAL3 Encampment status art: {error:#}");
                }
                None
            }
        };
        let confirm =
            atlas.and_then(|atlas| atlas.sprite("ui/GameMainUI/MUIDialog/Normal/Yes0.tga"));
        Ok(Self {
            table: load("SubGame/Encampment/TurnTable.tga")?,
            pointer: load("SubGame/Encampment/Pointer.tga")?,
            remark: load("SubGame/Encampment/Remark.tga")?,
            heads: [
                load("SubGame/Encampment/head0.tga")?,
                load("SubGame/Encampment/head1.tga")?,
                load("SubGame/Encampment/head2.tga")?,
                load("SubGame/Encampment/head3.tga")?,
                load("SubGame/Encampment/head4.tga")?,
            ],
            notes,
            prompt,
            reward,
            status,
            confirm,
        })
    }
}

pub(crate) fn language_entry<'a>(language: &'a str, key: &str) -> Option<&'a str> {
    language.lines().find_map(|line| {
        let (label, value) = line.trim_start().split_once('$')?;
        if label.trim() != key {
            return None;
        }
        value.split_once('&').map(|(text, _)| text)
    })
}

pub(crate) struct Wheel {
    pointer_angle: f32,
    speed: f32,
    running: bool,
    completed: bool,
    braking: bool,
    speed_limit: f32,
    roles: [i32; 4],
}

impl Default for Wheel {
    fn default() -> Self {
        Self {
            pointer_angle: 0.,
            speed: 0.,
            running: false,
            completed: false,
            braking: false,
            speed_limit: 10.,
            roles: [-1; 4],
        }
    }
}

impl Wheel {
    fn start(&mut self) {
        self.running = true;
    }

    pub(crate) fn update(&mut self, dt: f32) {
        if !self.running || !dt.is_finite() || dt <= 0. {
            return;
        }
        // PAL3 0x52c480 updates speed first; child 0x442ff0 advances the
        // angle once per update and discards overshoot at 359 degrees.
        let step = f64::from(dt * 36.6) * f64::from(0.08_f32);
        let speed = f64::from(self.speed);
        self.speed = if self.braking {
            (speed - step).max(0.) as f32
        } else {
            (speed + step).min(f64::from(self.speed_limit)) as f32
        };
        if self.speed == 0. {
            self.running = false;
            self.completed = true;
            return;
        }
        let angle = f64::from(self.pointer_angle) + f64::from(self.speed);
        self.pointer_angle = if angle >= 359. { 0. } else { angle as f32 };
    }

    fn reward(&self) -> i32 {
        match 360. - self.pointer_angle {
            angle if angle <= 180. => 0,
            angle if angle <= 270. => 30,
            angle if angle <= 318.6 => 50,
            angle if angle <= 354.2 => 75,
            angle if angle <= 359. => 100,
            _ => 0,
        }
    }

    pub(crate) fn select_roles(&mut self, roles: i32, draw: &mut impl FnMut() -> i32) {
        for slot in &mut self.roles {
            loop {
                let role = draw().rem_euclid(5);
                if roles & (1 << role) != 0 {
                    *slot = role;
                    break;
                }
                if roles == 0 {
                    return;
                }
            }
        }
    }

    pub(crate) fn selected(&self, role: i32) -> bool {
        self.roles.iter().all(|&selected| selected == role)
    }

    pub(crate) fn reward_role(&self) -> Option<i32> {
        if self.roles[0] < 0 {
            return None;
        }
        (0..5).find(|&role| self.selected(role))
    }

    pub(crate) fn awaiting_settlement(&self) -> bool {
        self.completed && self.roles[0] < 0
    }

    pub(crate) fn settle(
        &mut self,
        state: &mut PersistentState,
        data: &StatsData,
        draw: &mut impl FnMut() -> i32,
    ) {
        if !self.awaiting_settlement() {
            return;
        }
        let party: Vec<_> = state.party().members().collect();
        if party.is_empty() {
            return;
        }
        self.select_roles(party.iter().fold(0, |mask, role| mask | (1 << role)), draw);
        let reward = self.reward();
        match self.reward_role() {
            Some(role @ (0 | 4)) => {
                for resource in [Resource::Hp, Resource::Qi, Resource::Mp] {
                    state.stats_mut().restore_resource(role, resource, data);
                }
            }
            // PAL3 0x52d326/0x52d38f/0x52d3f0: favor and a separate HP
            // recovery before the party-wide recovery at 0x52d43a.
            Some(role @ (1..=3)) => {
                state.add_favor(role, JACKPOT_FAVOR);
                state.stats_mut().encampment_reward(role, reward, data);
            }
            _ => {}
        }
        for role in party {
            state.stats_mut().encampment_reward(role, reward, data);
        }
    }

    fn reset(&mut self) {
        *self = Self {
            speed_limit: 5.,
            ..Self::default()
        };
    }
}

impl Encampment {
    pub(crate) fn phase(&self) -> IntroPhase {
        self.phase
    }

    pub(crate) fn remark_hit(&self, pos: [f32; 2]) -> bool {
        WheelLayout::hit(WheelLayout::REMARK, pos)
    }

    pub(crate) fn update_prompt(&mut self, dt: f32) {
        if self.phase == IntroPhase::Prompt {
            self.prompt_age += dt.max(0.);
        }
    }

    pub(crate) fn click_wheel(&mut self) {
        match self.phase {
            IntroPhase::Remark => self.phase = IntroPhase::Prompt,
            IntroPhase::Prompt if self.prompt_age > 0.6 => {
                self.phase = IntroPhase::Wheel;
                self.wheel.start();
            }
            IntroPhase::Prompt => {}
            IntroPhase::Wheel if !self.wheel.running && !self.wheel.completed => self.wheel.start(),
            IntroPhase::Wheel if self.wheel.running => self.wheel.braking = true,
            IntroPhase::Wheel | IntroPhase::Reward | IntroPhase::Status => {}
        }
    }

    pub(crate) fn reset(&mut self) {
        self.wheel.reset();
        self.phase = IntroPhase::Remark;
        self.prompt_age = 0.;
        self.confirm_pressed = false;
        self.party_status.clear();
    }

    pub(crate) fn settle(
        &mut self,
        state: &mut PersistentState,
        data: &StatsData,
        draw: &mut impl FnMut() -> i32,
    ) {
        self.wheel.settle(state, data, draw);
        if self.phase == IntroPhase::Wheel
            && self.wheel.completed
            && !self.wheel.awaiting_settlement()
        {
            self.phase = IntroPhase::Reward;
        }
    }

    fn confirm_button(&self) -> [f32; 4] {
        WheelLayout::confirm_button(
            self.sprites
                .as_ref()
                .and_then(|sprites| sprites.confirm.as_ref()),
        )
    }

    pub(crate) fn update_result(
        &mut self,
        dt: f32,
        input: ResultInput,
        state: &PersistentState,
        data: &StatsData,
    ) -> bool {
        match self.phase {
            IntroPhase::Reward => {
                let button = self.confirm_button();
                if let Some(pos) = input.press {
                    self.confirm_pressed = WheelLayout::hit(button, pos);
                }
                // The affirmative control emits its command on an inside release (0x43ac87).
                let clicked = input.release.is_some_and(|pos| {
                    std::mem::take(&mut self.confirm_pressed) && WheelLayout::hit(button, pos)
                });
                if input.enter || clicked {
                    self.party_status = PartyCard::snapshot(state, data);
                    self.phase = IntroPhase::Status;
                }
            }
            IntroPhase::Status => {
                // The native parent releases the table when any present role's HP meter is ready.
                let ready = self.party_status.iter().any(|card| card.meters[0].ready);
                if ready
                    && input
                        .press
                        .is_some_and(|pos| WheelLayout::hit(WheelLayout::TABLE, pos))
                {
                    return true;
                }
                for card in &mut self.party_status {
                    for meter in &mut card.meters {
                        meter.update(dt);
                    }
                }
            }
            _ => {}
        }
        false
    }
}

impl Encampment {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        operand: i32,
    ) -> anyhow::Result<Self> {
        if assets.game() != crate::GameType::PAL3 {
            anyhow::bail!("Encampment is PAL3-only");
        }

        let adventure = scenes
            .scene()
            .ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
        let lighting = assets
            .load_battle_lighting(&std::path::Path::new("/basedata/basedata").join(ENCAMPMODEL));
        scene.set_lighting(lighting);
        let root = assets.load_minigame_model(ENCAMPMODEL)?;
        scene.add_entity(root);
        for (index, name) in ["101", "104", "105", "107", "102"].iter().enumerate() {
            let entity = assets
                .load_role(name, "stand", format!("Encampment role {index}"), true)
                .ok_or_else(|| anyhow::anyhow!("Cannot load Encampment role {name}"))?;
            let position = [
                Vec3::new(106., 0., -204.),
                Vec3::new(4., 0., -167.),
                Vec3::new(-89., 0., -196.),
                Vec3::new(-86., 0., -276.),
                Vec3::new(89., 0., -270.),
            ][index];
            entity.transform().borrow_mut().set_position(&position);
            scene.add_entity(entity);
        }
        if let Some(flag) = usize::try_from(operand).ok().and_then(|i| FLAGS.get(i)) {
            scene.add_entity(assets.load_minigame_model(flag)?);
        }
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(86., 0., -200.))
            .look_at(&Vec3::new(0., 20., -703.));
        scenes.push_scene(scene.clone());
        Ok(Self {
            scene,
            adventure,
            adventure_active,
            wheel: Wheel::default(),
            sprites: None,
            phase: IntroPhase::Remark,
            prompt_age: 0.,
            confirm_pressed: false,
            party_status: Vec::new(),
        })
    }

    pub(crate) fn load_ui(
        &mut self,
        assets: &AssetManager,
        uploader: &SpriteUploader,
        atlas: Option<&IPal3UiAtlas>,
    ) {
        if self.sprites.is_none() {
            match WheelSprites::load(assets, uploader, atlas) {
                Ok(sprites) => self.sprites = Some(sprites),
                Err(error) => log::warn!("Cannot load PAL3 Encampment wheel: {error:#}"),
            }
        }
    }

    pub(crate) fn wheel(&mut self) -> &mut Wheel {
        &mut self.wheel
    }

    pub(crate) fn draw(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn radiance_scripting::TextureResolver,
    ) -> anyhow::Result<()> {
        let Some(sprites) = &self.sprites else {
            return Ok(());
        };
        let Some(vp) = super::ui_art::FittedViewport::new(ui.io().display_size) else {
            return Ok(());
        };
        let mut draw =
            |sprite: &ComRc<ISprite>, rect| draw_sprite(ui, textures, vp, sprite, rect, 1., true);
        if self.phase == IntroPhase::Remark {
            return draw(&sprites.remark, WheelLayout::REMARK);
        }
        if self.phase == IntroPhase::Prompt {
            for (sprite, rect) in sprites.notes.iter().zip(WheelLayout::note_rects()) {
                draw_sprite(ui, textures, vp, sprite, rect, 1., false)?;
            }
            let [left, top, right, bottom] = WheelLayout::PROMPT_TEXT;
            let [min, max] = vp.rect([left, top, right, bottom]);
            with_encampment_text_window(ui, "##encampment-prompt", min, max, vp.scale, |ui| {
                let mut y = min[1];
                let mut line = String::new();
                for ch in sprites.prompt.chars() {
                    if ch == '\n'
                        || (!line.is_empty()
                            && ui.calc_text_size(format!("{line}{ch}"))[0] > max[0] - min[0])
                    {
                        ui.get_window_draw_list().add_text(
                            [min[0], y],
                            WheelLayout::PROMPT_COLOR,
                            &line,
                        );
                        y += ui.text_line_height();
                        line.clear();
                    }
                    if ch != '\n' {
                        line.push(ch);
                    }
                }
                if !line.is_empty() {
                    ui.get_window_draw_list().add_text(
                        [min[0], y],
                        WheelLayout::PROMPT_COLOR,
                        &line,
                    );
                }
            });
            return Ok(());
        }
        draw(&sprites.table, WheelLayout::TABLE)?;
        for (index, role) in self.wheel.roles.iter().enumerate() {
            if let Ok(role) = usize::try_from(*role)
                && let Some(head) = sprites.heads.get(role)
            {
                draw(head, WheelLayout::HEADS[index])?;
            }
        }
        let radians = -self.wheel.pointer_angle.to_radians();
        let pivot = WheelLayout::center(WheelLayout::POINTER);
        let point = |x: f32, y: f32| {
            vp.point([
                pivot[0] + (x - pivot[0]) * radians.cos() - (y - pivot[1]) * radians.sin(),
                pivot[1] + (x - pivot[0]) * radians.sin() + (y - pivot[1]) * radians.cos(),
            ])
        };
        let pointer = resolve_texture(textures, &sprites.pointer)?;
        let [left, top, right, bottom] = WheelLayout::POINTER;
        let ([u0, v0], [u1, v1]) =
            super::ui_art::sprite_cropped_uvs(&sprites.pointer, right - left, bottom - top);
        ui.get_background_draw_list()
            .add_image_quad(
                pointer,
                point(left, top),
                point(right, top),
                point(right, bottom),
                point(left, bottom),
            )
            .uv([u0, v0], [u1, v0], [u1, v1], [u0, v1])
            .build();
        let mut labels: Vec<([f32; 2], String)> = Vec::new();
        if self.phase == IntroPhase::Reward {
            let reward = sprites
                .reward
                .text(self.wheel.reward_role(), self.wheel.reward());
            for (line, y) in reward
                .lines()
                .filter(|line| !line.is_empty())
                .zip([266., 288.])
            {
                labels.push(([400., y], line.trim_start().to_owned()));
            }
            let button = self.confirm_button();
            if let Some(confirm) = &sprites.confirm {
                draw_sprite(ui, textures, vp, confirm, button, 1., true)?;
            } else {
                labels.push((WheelLayout::center(button), "确定".to_owned()));
            }
        } else if self.phase == IntroPhase::Status {
            for (slot, card) in self.party_status.iter().enumerate() {
                let x = slot as f32 * 202.;
                if let Some(status) = &sprites.status {
                    let [background, hp_label, mp_label, bar, hp_fill, mp_fill] = &status.art;
                    draw_sprite(
                        ui,
                        textures,
                        vp,
                        background,
                        [x, 0., x + 192., 256.],
                        1.,
                        true,
                    )?;
                    if let Some(portrait) = &status.portraits[card.role as usize] {
                        draw_sprite(
                            ui,
                            textures,
                            vp,
                            portrait,
                            [x + 58., 33., x + 123., 119.],
                            1.,
                            true,
                        )?;
                    } else {
                        labels.push((
                            [x + 90., 87.],
                            sprites.reward.roles[card.role as usize].clone(),
                        ));
                    }
                    for (meter, (label, fill, y)) in card
                        .meters
                        .iter()
                        .zip([(hp_label, hp_fill, 132.), (mp_label, mp_fill, 158.)])
                    {
                        draw_sprite(
                            ui,
                            textures,
                            vp,
                            label,
                            [x + 40., y, x + 62., y + 19.],
                            1.,
                            true,
                        )?;
                        draw_sprite(
                            ui,
                            textures,
                            vp,
                            bar,
                            [x + 56., y + 6., x + 132., y + 18.],
                            1.,
                            true,
                        )?;
                        if meter.displayed > 0. {
                            draw_sprite(
                                ui,
                                textures,
                                vp,
                                fill,
                                [x + 58., y + 8., x + 130., y + 17.],
                                meter.displayed / Meter::FILL_WIDTH,
                                true,
                            )?;
                        }
                        labels.push(([x + 106., y], meter.label()));
                    }
                } else {
                    labels.push((
                        [x + 90., 87.],
                        sprites.reward.roles[card.role as usize].clone(),
                    ));
                    labels.push(([x + 90., 132.], format!("精 {}", card.meters[0].label())));
                    labels.push(([x + 90., 158.], format!("神 {}", card.meters[1].label())));
                }
            }
        }
        if !labels.is_empty() {
            let [min, max] = vp.rect([0., 0., 800., 600.]);
            with_encampment_text_window(ui, "##encampment-result", min, max, vp.scale, |ui| {
                for (pos, text) in &labels {
                    draw_result_text(ui, vp.point(*pos), text);
                }
            });
        }
        Ok(())
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ComRc<ISceneManager>) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(self, scenes: &ComRc<ISceneManager>) {
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
        self.adventure.set_active(self.adventure_active);
    }
}

fn resolve_texture(
    textures: &mut dyn radiance_scripting::TextureResolver,
    sprite: &ISprite,
) -> anyhow::Result<imgui::TextureId> {
    textures
        .resolve(i64::from(sprite.com_id()))
        .ok_or_else(|| anyhow::anyhow!("Encampment texture unavailable"))
}

fn draw_sprite(
    ui: &imgui::Ui,
    textures: &mut dyn radiance_scripting::TextureResolver,
    vp: super::ui_art::FittedViewport,
    sprite: &ISprite,
    [left, top, right, bottom]: [f32; 4],
    fraction: f32,
    crop_standalone: bool,
) -> anyhow::Result<()> {
    let texture = resolve_texture(textures, sprite)?;
    let ([u0, v0], [u1, v1]) = if crop_standalone {
        super::ui_art::sprite_cropped_uvs(sprite, right - left, bottom - top)
    } else {
        ([sprite.u0(), sprite.v0()], [sprite.u1(), sprite.v1()])
    };
    let [min, max] = vp.rect([left, top, left + (right - left) * fraction, bottom]);
    ui.get_background_draw_list()
        .add_image(texture, min, max)
        .uv_min([u0, v0])
        .uv_max([u0 + (u1 - u0) * fraction, v1])
        .build();
    Ok(())
}

fn with_encampment_text_window(
    ui: &imgui::Ui,
    id: &str,
    min: [f32; 2],
    max: [f32; 2],
    viewport_scale: f32,
    draw: impl FnOnce(&imgui::Ui),
) {
    ui.window(id)
        .position(min, imgui::Condition::Always)
        .size([max[0] - min[0], max[1] - min[1]], imgui::Condition::Always)
        .title_bar(false)
        .draw_background(false)
        .scroll_bar(false)
        .movable(false)
        .resizable(false)
        .save_settings(false)
        .mouse_inputs(false)
        .nav_inputs(false)
        .focus_on_appearing(false)
        .build(|| {
            ui.set_window_font_scale(super::ui_art::retail_font_scale(
                viewport_scale,
                ui.current_font_size(),
            ));
            draw(ui);
            ui.set_window_font_scale(1.);
        });
}

fn draw_result_text(ui: &imgui::Ui, [x, y]: [f32; 2], text: &str) {
    let [w, h] = ui.calc_text_size(text);
    let [x, y] = [x - w * 0.5, y - h * 0.5];
    let list = ui.get_window_draw_list();
    list.add_text([x + 1., y + 1.], [0., 0., 0., 1.], text);
    list.add_text([x, y], WheelLayout::PROMPT_COLOR, text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::{CoreScene, DefaultSceneManager};

    #[test]
    fn encampment_native_wheel_head_pointer_and_confirmation_geometry() {
        assert_eq!(WheelLayout::REMARK, [125., 172., 675., 428.]);
        assert_eq!(WheelLayout::PROMPT, [250., 200., 550., 328.]);
        assert_eq!(WheelLayout::PROMPT_TEXT, [256., 228., 544., 290.]);
        assert!(WheelLayout::hit(WheelLayout::REMARK, [125., 172.]));
        assert!(!WheelLayout::hit(WheelLayout::REMARK, [675., 172.]));
        assert_eq!(
            WheelLayout::note_rects(),
            [
                [250., 200., 282., 232.],
                [250., 296., 282., 328.],
                [518., 296., 550., 328.],
                [518., 200., 550., 232.],
                [250., 232., 282., 296.],
                [282., 296., 518., 328.],
                [518., 232., 550., 296.],
                [282., 200., 518., 232.],
                [282., 232., 518., 296.],
            ]
        );
        assert_eq!(WheelLayout::TABLE, [200., 160., 618., 578.]);
        assert_eq!(WheelLayout::POINTER, [383., 272., 431., 464.]);
        assert_eq!(WheelLayout::center(WheelLayout::POINTER), [407., 368.]);
        assert_eq!(
            WheelLayout::HEADS,
            [
                [370., 160., 448., 238.],
                [202., 336., 280., 414.],
                [370., 496., 448., 574.],
                [538., 336., 616., 414.],
            ]
        );
        assert_eq!(WheelLayout::confirm_button(None), [372., 326., 428., 348.]);
    }

    #[test]
    fn encampment_prompt_text_is_native_lang380() {
        assert_eq!(
            language_entry(
                "Lang379 $other&\nLang380 $轮盘旋转开始后点击左键令其停止。指针停止的区域决定恢复量多少。&\nLang381 $after&",
                "Lang380"
            ),
            Some("轮盘旋转开始后点击左键令其停止。指针停止的区域决定恢复量多少。")
        );
        assert_eq!(language_entry("Lang379 $other&", "Lang380"), None);
    }

    #[test]
    fn encampment_native_reward_notice_includes_role_and_all_party_recovery() {
        let labels = RewardLabels::parse("Lang064 $景天&\nLang065 $雪见&\nLang066 $龙葵&\nLang067 $紫萱&\nLang068 $长卿&\nLang014 $精&\nLang154 $精气神全满&\nLang155 $好感&\nLang156 $恢复&\nLang185 $全体&").unwrap();
        assert_eq!(labels.text(None, 50), "\n          全体恢复精50%");
        assert_eq!(
            labels.text(Some(0), 75),
            "\n          景天精气神全满\n          全体恢复精75%"
        );
        assert_eq!(
            labels.text(Some(3), 100),
            "\n            紫萱好感+10\n          全体恢复精100%"
        );
    }

    #[test]
    fn encampment_pointer_and_rewards_match_retail_frame_traces() {
        let data = super::super::loaders::stats::test_data();
        // PAL3 0x52c480 followed by 0x442ff0 per frame, with non-wheel calls stubbed.
        for (spin_frames, stop_frame, angle, reward) in [
            (60, 121, 175.67998, 30),
            (125, 251, 42.016815, 50),
            (150, 301, 18.446411, 75),
            (250, 455, 319.426, 0),
        ] {
            let mut wheel = Wheel::default();
            wheel.start();
            for frame in 0..stop_frame {
                if frame == spin_frames {
                    wheel.braking = true;
                }
                assert!(!wheel.completed);
                wheel.update(1. / 60.);
            }
            assert!(wheel.completed);
            assert_eq!(wheel.speed, 0.);
            assert!((wheel.pointer_angle - angle).abs() < 0.001);
            assert_eq!(wheel.reward(), reward);

            let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
            state.party_mut().set_in_team(1, true);
            state.stats_mut().fill_all_resources(&data);
            let max = [0, 1, 2].map(|role| state.stats().character(role).unwrap().current());
            for role in 0..3 {
                state.stats_mut().set_resource(role, Resource::Hp, 1, &data);
            }
            let mut portraits = [0, 1, 1, 1].into_iter();
            wheel.settle(&mut state, &data, &mut || portraits.next().unwrap());
            wheel.update(1.);
            wheel.settle(&mut state, &data, &mut || panic!("round already settled"));
            assert!((wheel.pointer_angle - angle).abs() < 0.001);
            for (role, max) in max.into_iter().enumerate() {
                let current = state.stats().character(role as i32).unwrap().current();
                let hp = if role == 2 {
                    1
                } else {
                    (1 + max.hp * reward / 100).min(max.hp)
                };
                assert_eq!((current.hp, current.qi, current.mp), (hp, max.qi, max.mp));
                assert_eq!(state.favor(role as i32), 0);
            }
        }
    }

    #[test]
    fn encampment_reward_sectors_include_the_upper_bound_and_do_not_wrap() {
        for (edge, below, above) in [
            (180., 0, 30),
            (270., 30, 50),
            (318.6, 50, 75),
            (354.2, 75, 100),
            (359., 100, 0),
        ] {
            for (sector, reward) in [(edge - 0.01, below), (edge, below), (edge + 0.01, above)] {
                let wheel = Wheel {
                    pointer_angle: 360. - sector,
                    ..Default::default()
                };
                assert_eq!(wheel.reward(), reward, "sector {sector}");
            }
        }
        assert_eq!(Wheel::default().reward(), 0);
    }

    #[test]
    fn encampment_pointer_discards_wrap_overshoot_and_does_not_move_at_rest() {
        for (angle, expected) in [(356., 358.), (357., 0.), (358., 0.)] {
            let mut wheel = Wheel {
                pointer_angle: angle,
                speed: 2.,
                speed_limit: 2.,
                running: true,
                ..Default::default()
            };
            wheel.update(f32::NAN);
            wheel.update(0.);
            assert_eq!(wheel.pointer_angle, angle);
            wheel.update(1. / 60.);
            assert_eq!(wheel.pointer_angle, expected);
            wheel.braking = true;
            wheel.update(1.);
            assert!(wheel.completed);
            assert_eq!(wheel.pointer_angle, expected);
        }
    }

    #[test]
    fn encampment_role_draws_reject_absent_party_roles_and_allows_repeats() {
        let mut wheel = Wheel::default();
        let mut values = [1, 4, 3, 4, 2, 1].into_iter();
        wheel.select_roles((1 << 1) | (1 << 4), &mut || values.next().unwrap());
        assert_eq!(wheel.roles, [1, 4, 4, 1]);
        assert!(!wheel.selected(4));
    }

    #[test]
    fn encampment_role_reward_and_reset() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.reward_role(), None);
        wheel.roles = [4; 4];
        assert_eq!(wheel.reward_role(), Some(4));
        wheel.reset();
        assert_eq!(wheel.roles, [-1; 4]);
        assert_eq!(wheel.speed_limit, 5.);
        assert_eq!(wheel.reward_role(), None);
    }

    #[test]
    fn encampment_matching_favor_portraits_award_ten_once_in_addition_to_hp() {
        let data = super::super::loaders::stats::test_data();
        for role in 1..=3 {
            let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
            state.party_mut().set_in_team(role, true);
            state.add_favor(role, 97);
            state.stats_mut().fill_all_resources(&data);
            let max_hp = state.stats().character(role).unwrap().current().hp;
            state.stats_mut().set_resource(role, Resource::Hp, 0, &data);

            let mut wheel = Wheel {
                pointer_angle: 175.68,
                ..Default::default()
            };
            wheel.settle(&mut state, &data, &mut || panic!("round has not completed"));
            assert_eq!(state.favor(role), 97);

            wheel.completed = true;
            wheel.settle(&mut state, &data, &mut || role);
            assert_eq!(state.favor(role), 107);
            assert_eq!(state.favor(0), 0);
            assert_eq!(
                state.stats().character(role).unwrap().current().hp,
                2 * (30 * max_hp / 100)
            );

            wheel.settle(&mut state, &data, &mut || panic!("round already settled"));
            assert_eq!(state.favor(role), 107);
        }
    }

    #[test]
    fn encampment_mixed_portraits_and_full_recovery_jackpots_do_not_award_favor() {
        let data = super::super::loaders::stats::test_data();
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        for role in [1, 4] {
            state.party_mut().set_in_team(role, true);
        }
        for portraits in [[1, 1, 1, 0], [0; 4], [4; 4]] {
            let mut wheel = Wheel {
                completed: true,
                ..Default::default()
            };
            let mut draws = portraits.into_iter();
            wheel.settle(&mut state, &data, &mut || draws.next().unwrap());
            assert_eq!([state.favor(0), state.favor(1), state.favor(4)], [0; 3]);
        }
    }

    #[test]
    fn encampment_acknowledgement_shows_post_payout_party_and_waits_for_a_fresh_table_click() {
        let data = super::super::loaders::stats::test_data();
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        state.party_mut().set_in_team(3, true);
        state.stats_mut().fill_all_resources(&data);
        state.stats_mut().set_resource(3, Resource::Hp, 1, &data);
        let mut arena = Encampment {
            scene: CoreScene::create(),
            adventure: CoreScene::create(),
            adventure_active: false,
            wheel: Wheel {
                completed: true,
                pointer_angle: 175.68,
                ..Default::default()
            },
            sprites: None,
            phase: IntroPhase::Wheel,
            prompt_age: 0.,
            confirm_pressed: false,
            party_status: Vec::new(),
        };
        arena.settle(&mut state, &data, &mut || 3);
        assert_eq!(state.favor(3), 10);
        let paid = state.stats().character(3).unwrap().current();
        assert!(paid.hp > 1);
        let table = ResultInput {
            press: Some([500., 400.]),
            ..Default::default()
        };
        assert!(!arena.update_result(2., table, &state, &data));
        assert_eq!(arena.phase(), IntroPhase::Reward);
        let button = Some(WheelLayout::center(arena.confirm_button()));
        let release = ResultInput {
            release: button,
            ..Default::default()
        };
        assert!(!arena.update_result(2., release, &state, &data));
        assert_eq!(arena.phase(), IntroPhase::Reward);
        assert!(!arena.update_result(
            2.,
            ResultInput {
                press: button,
                ..Default::default()
            },
            &state,
            &data
        ));
        assert_eq!(arena.phase(), IntroPhase::Reward);
        assert!(!arena.update_result(2., release, &state, &data));
        assert_eq!(arena.phase(), IntroPhase::Status);
        assert_eq!(
            arena
                .party_status
                .iter()
                .map(|card| card.role)
                .collect::<Vec<_>>(),
            [0, 3]
        );
        assert!(
            arena
                .party_status
                .iter()
                .all(|card| card.meters[0].displayed == 0.)
        );

        assert!(!arena.update_result(1.5, table, &state, &data));
        assert!(!arena.update_result(0., table, &state, &data));
        assert!(!arena.party_status[0].meters[0].ready);
        let [hp, mp] = &arena.party_status[1].meters;
        assert!(hp.ready);
        assert_eq!(hp.label(), format!("{}/{}", paid.hp, hp.max));
        assert_eq!(mp.displayed, 54.);
        assert!(!arena.update_result(
            0.,
            ResultInput {
                enter: true,
                press: Some([199., 400.]),
                ..Default::default()
            },
            &state,
            &data
        ));
        assert!(arena.update_result(0., table, &state, &data));
        arena.settle(&mut state, &data, &mut || {
            panic!("acknowledgement must not settle again")
        });
        assert_eq!(state.stats().character(3).unwrap().current(), paid);
        assert_eq!(state.favor(3), 10);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_encampment_enters_and_restores_adventure() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let arena = Encampment::enter(&assets, &scenes, 0).unwrap();
        let mut arena = arena;
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        assert_eq!(arena.phase(), IntroPhase::Remark);
        arena.click_wheel();
        assert_eq!(arena.phase(), IntroPhase::Prompt);
        arena.update_prompt(0.6);
        arena.click_wheel();
        assert_eq!(arena.phase(), IntroPhase::Prompt);
        arena.update_prompt(0.01);
        arena.click_wheel();
        assert_eq!(arena.phase(), IntroPhase::Wheel);
        assert!(arena.wheel().running);
        let cache = radiance_scripting::services::texture_cache::ImguiTextureCache::new(
            super::super::scene::alpha_test_factory(),
        );
        use crate::openpal3::{
            loaders::tli::TliDict,
            ui_atlas::{AtlasManifest, Pal3UiAtlas},
        };
        let uploader = SpriteUploader::new(&cache);
        let manifest = assets
            .vfs()
            .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
            .unwrap();
        let atlas_index = TliDict::parse(&manifest);
        assert!(
            atlas_index
                .get("ui/GameMainUI/MUIDialog/Normal/Yes0.tga")
                .is_some()
        );
        for role in 0..5 {
            assert!(
                atlas_index
                    .get(&format!("ui/GameMainUI/Communal/AttFrameHead{role}.tga"))
                    .is_some()
            );
        }
        arena.load_ui(&assets, &uploader, None);
        let sprites = arena.sprites.as_ref().unwrap();
        assert_eq!(sprites.notes.len(), 9);
        assert_eq!(
            sprites.prompt,
            "轮盘旋转开始后点击左键令其停止。指针停止的区域决定恢复量多少。"
        );
        assert_eq!(sprites.reward.text(None, 50), "\n          全体恢复精50%");
        assert!(sprites.status.is_some());
        let data = assets.stats_data();
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        state.stats_mut().fill_all_resources(&data);
        arena.wheel().completed = true;
        arena.settle(&mut state, &data, &mut || 0);
        assert!(!arena.update_result(
            0.,
            ResultInput {
                enter: true,
                ..Default::default()
            },
            &state,
            &data
        ));
        assert!(!arena.update_result(2., ResultInput::default(), &state, &data));
        assert!(!arena.update_result(0., ResultInput::default(), &state, &data));
        assert!(arena.update_result(
            0.,
            ResultInput {
                press: Some([500., 400.]),
                ..Default::default()
            },
            &state,
            &data
        ));
        arena.leave(&scenes);
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
    }
}
