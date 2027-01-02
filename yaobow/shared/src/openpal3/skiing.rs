use std::{
    cell::{Cell, RefCell},
    io::BufReader,
    rc::Rc,
    time::Duration,
};

use radiance::platform_time::Instant;
use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::StoreExt;
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IAnimatedMeshComponentExt, IComponent, IEntity, IEntityExt, IScene,
        ISceneExt, ISceneManager, IStaticMeshComponent,
    },
    components::mesh::{
        AnimatedMeshComponent, MorphAnimationState, StaticMeshComponent, event::AnimationEvent,
    },
    input::{InputEngine, Key, MouseButton},
    math::Vec3,
    scene::{Camera, CoreEntity, CoreScene},
};
use radiance_scripting::{
    TextureResolver, comdef::services::ISprite, services::sprite::SpriteUploader,
};
use rand::{RngCore, rngs::OsRng};

use crate::scripting::sce::fade::{FadeController, FadeKind, FadeWait};

use super::{
    appraisal_art::{
        NOTE, NOTE_ANIMATION_SEC, note_animation_blend, note_rects, opening_note_panel,
    },
    asset_manager::AssetManager,
    minigames::{
        NativeCourseStep, SKIING_COURSE_LENGTH, SKIING_OBSTACLE_COUNT, SKIING_TREASURE_IDS,
        SkiingInput, SkiingPhase, SkiingSession, SkiingSnowballCatch, SkiingSnowballPose,
    },
};

const ROOT: &str = "SubGame/Skee/SkeeScene";
const TERRAIN: &str = "SubGame/Skee/SkeeScene/Scene/m22-6.POL";
const PACKED_TRACK: &str = "/basedata/basedata/SubGame/Skee/SkeeScene/Scene/Skee_path.ASE";
const LOOSE_TRACK: &str = "/basedata/Skee_path.ASE";
const LANE_WIDTH: f32 = 125.;
const CHASE_TARGET_HEIGHT: f32 = 200.;
const CHASE_DISTANCE: f32 = 780.;
const CHASE_PITCH_DEGREES: f32 = -56.;
const CHASE_HALF_FOV_DEGREES: f32 = 13.;
const HALFWAY_YAW_DEGREES: u8 = 80;
const HALFWAY_HOLD_MS: u128 = 2600;
const RETAIL_RIDER_TICKS_PER_SECOND: f32 = 46.68;
const RETAIL_SNOWBALL_SPEED: f32 = 10.86;
const RETAIL_RIDER_BASE_SPEED: f32 = 10.86;
const RETAIL_RIDER_MAX_SPEED: f32 = 28.86;
const RETAIL_RIDER_ACCEL_RATE: f32 = 0.12;
const RETAIL_RIDER_BOOST_STEP: f32 = 0.2;
const RETAIL_RIDER_JUMP_SPEED: f32 = 6.0;
const RETAIL_RIDER_JUMP_GRAVITY: f32 = 0.03;
const RETAIL_RIDER_FINISH_DECEL: f64 = 0.5;
const SKIING_FRAME_WINDOW: usize = 62;

pub(super) fn collected_treasures(session: &SkiingSession) -> [bool; SKIING_TREASURE_IDS.len()] {
    std::array::from_fn(|i| session.treasures()[i].collected)
}

fn pickup_prefix(vfs: &mini_fs::MiniFs) -> Result<String> {
    let language = vfs
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
        .map_err(|error| anyhow::anyhow!("reading AssisLang.lang: {error}"))?;
    super::encampment::language_entry(&language, "Lang157")
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .context("missing Skiing pickup prefix Lang157")
}

pub(super) fn pickup_feedback(
    assets: &AssetManager,
    session: &SkiingSession,
    collected_before: [bool; SKIING_TREASURE_IDS.len()],
) -> (Vec<String>, impl Iterator<Item = &'static str> + use<>) {
    let mut names = session
        .treasures()
        .iter()
        .zip(collected_before)
        .filter(|(treasure, was_collected)| treasure.collected && !was_collected)
        .map(|(treasure, _)| treasure.name.as_str())
        .peekable();
    let notices: Vec<_> = if names.peek().is_some() {
        let prefix = pickup_prefix(assets.vfs()).unwrap_or_else(|error| {
            log::warn!("Cannot localize PAL3 Skiing pickup notice: {error:#}");
            "得到".to_owned()
        });
        names.map(|name| format!("{prefix}{name}")).collect()
    } else {
        Vec::new()
    };
    let cues = std::iter::repeat_n("wa006", notices.len());
    (notices, cues)
}

const HUD_TIMER: [f32; 4] = [681., 0., 800., 92.];
const HUD_DIGITS: [[f32; 4]; 2] = [[729., 16., 761., 40.], [753., 16., 785., 40.]];
const HUD_WARNING: [f32; 4] = [644., 200., 700., 264.];
const INTRO_RECT: [f32; 4] = [186., 260., 614., 388.];
const RESULT_RECT: [f32; 4] = [320., 221., 480., 411.];
const NOTE_DEBOUNCE_MS: u128 = 600;
const INTRO_LANGUAGE: [&str; 4] = ["Lang254", "Lang255", "Lang256", "Lang257"];

pub(super) struct SkiingPresentation {
    text: String,
    art: Option<Vec<ComRc<ISprite>>>,
    first_update: Option<Instant>,
    intro: NoteState,
    result: Option<SkiingResult>,
}

enum NoteState {
    Opening(f32),
    Ready(f32),
    Closing(f32),
    Done,
}

impl NoteState {
    fn is_open(&self) -> bool {
        matches!(self, Self::Opening(_) | Self::Ready(_))
    }

    fn update(&mut self, dt: f32, elapsed_ms: u128, dismiss: bool) -> bool {
        let was_open = self.is_open();
        match self {
            Self::Opening(age) => {
                *age += dt;
                if elapsed_ms > NOTE_DEBOUNCE_MS {
                    *self = Self::Ready(*age);
                }
            }
            Self::Ready(_) if dismiss => *self = Self::Closing(0.),
            Self::Ready(age) => *age += dt,
            Self::Closing(age) => {
                *age += dt;
                if *age >= NOTE_ANIMATION_SEC {
                    *self = Self::Done;
                }
            }
            _ => {}
        }
        was_open
    }

    fn panel(&self, [l, t, r, b]: [f32; 4]) -> Option<([f32; 4], bool)> {
        match *self {
            Self::Opening(age) | Self::Ready(age) => Some(opening_note_panel([l, t, r, b], age)),
            Self::Closing(age) => {
                let k = note_animation_blend(age);
                Some((
                    [l, (t + (b - t) * k).trunc(), (r + (l - r) * k).trunc(), b],
                    false,
                ))
            }
            Self::Done => None,
        }
    }
}

fn skiing_language(vfs: &mini_fs::MiniFs) -> Result<String> {
    vfs.read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
        .map_err(|error| anyhow::anyhow!("reading AssisLang.lang: {error}"))
}

fn skiing_language_entry<'a>(language: &'a str, key: &str) -> Result<&'a str> {
    super::encampment::language_entry(language, key)
        .filter(|text| !text.is_empty())
        .with_context(|| format!("missing Skiing {key}"))
}

fn intro_text(vfs: &mini_fs::MiniFs) -> Result<String> {
    let language = skiing_language(vfs)?;
    let lines = INTRO_LANGUAGE.map(|key| skiing_language_entry(&language, key));
    let [a, b, c, d] = lines;
    Ok([a?, b?, c?, d?].join("\n"))
}

fn result_labels(language: &str, won: bool) -> Result<[&str; 5]> {
    let [game, outcome, obtained, none, score] = [
        "Lang246",
        if won { "Lang188" } else { "Lang189" },
        "Lang190",
        "Lang074",
        "Lang192",
    ]
    .map(|key| skiing_language_entry(language, key));
    Ok([game?, outcome?, obtained?, none?, score?])
}

fn format_result<'a>(
    [game, outcome, obtained, none, score_label]: [&str; 5],
    score: u32,
    names: impl Iterator<Item = &'a str>,
) -> String {
    use std::fmt::Write as _;
    let mut text = format!("\n    {game}{outcome}\n\n    {obtained}\n");
    let mut names = names.peekable();
    if names.peek().is_none() {
        text.push_str("       ");
        text.push_str(none);
    } else {
        for name in names {
            let _ = writeln!(text, "    {name}");
        }
    }
    let _ = write!(text, "\n    {score_label} {score}");
    text
}

fn result_names(session: &SkiingSession, won: bool) -> impl Iterator<Item = &str> {
    session
        .treasures()
        .iter()
        .filter(move |treasure| won && treasure.collected)
        .map(|treasure| treasure.name.as_str())
}

pub(super) struct FinishCoast {
    speed: f32,
    distance: f32,
    world_units_per_host_unit: f32,
    can_move: bool,
    default_pose: bool,
}

impl FinishCoast {
    #[cfg(test)]
    fn new(speed: f32, distance: f32, world_units_per_host_unit: f32, timed_out: bool) -> Self {
        Self {
            speed: speed * world_units_per_host_unit / RETAIL_RIDER_TICKS_PER_SECOND,
            distance: distance.min(SKIING_COURSE_LENGTH),
            world_units_per_host_unit,
            can_move: timed_out,
            default_pose: false,
        }
    }

    fn step(&mut self, dt: f32) {
        let rider_delta = dt * RETAIL_RIDER_TICKS_PER_SECOND;
        if self.speed > 0. {
            // Retail compares the unrounded subtraction before clamping and selecting c01.
            let speed = f64::from(self.speed) - 0.5 * f64::from(rider_delta);
            if speed < 0. {
                self.default_pose = true;
            }
            self.speed = speed.max(0.) as f32;
        }
        if self.can_move {
            let travel = self.speed * rider_delta / self.world_units_per_host_unit;
            self.distance = (self.distance + travel).min(SKIING_COURSE_LENGTH);
        }
    }
}

struct SkiingResult {
    text: String,
    frozen_time: f32,
    coast: Option<FinishCoast>,
    fade: FadeController,
    fade_wait: FadeWait,
    modal: Option<(Instant, NoteState)>,
}

impl SkiingResult {
    fn new(text: String, frozen_time: f32, coast: Option<FinishCoast>) -> Self {
        let mut fade = FadeController::default();
        let mut fade_wait = FadeWait::new(FadeKind::BlackOut);
        fade_wait.poll(&mut fade);
        Self {
            text,
            frozen_time,
            coast,
            fade,
            fade_wait,
            modal: None,
        }
    }

    fn update(&mut self, dt: f32, now: Instant, dismiss: bool, native_stopped: bool) -> bool {
        if let Some((opened, note)) = &mut self.modal {
            let was_open = note.update(dt, now.duration_since(*opened).as_millis(), dismiss);
            return was_open && !note.is_open();
        }
        if let Some(coast) = &mut self.coast {
            coast.step(dt);
        }
        self.fade.frame(Some(dt), false, false);
        let rider_stopped = self
            .coast
            .as_ref()
            .map_or(native_stopped, |coast| coast.speed == 0.);
        if self.fade_wait.poll(&mut self.fade) && rider_stopped {
            self.modal = Some((now, NoteState::Opening(0.)));
        }
        false
    }
}

fn note_dismiss_pressed(input: &dyn InputEngine) -> bool {
    input.get_mouse_button_state(MouseButton::Left).pressed()
        || [
            Key::Enter,
            Key::Escape,
            Key::Space,
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Tab,
        ]
        .into_iter()
        .any(|key| input.get_key_state(key).pressed())
}

impl SkiingPresentation {
    pub(super) fn load(assets: &AssetManager, uploader: Option<&SpriteUploader>) -> Self {
        let vfs = assets.vfs();
        let text = intro_text(vfs).unwrap_or_else(|error| {
            log::warn!("Cannot localize PAL3 Skiing intro: {error:#}");
            "避开障碍，收集宝物，并在时间用完前抵达终点。".to_owned()
        });
        let art = uploader.and_then(|uploader| {
            match NOTE
                .iter()
                .map(|path| upload_image(vfs, uploader, path))
                .collect()
            {
                Ok(art) => Some(art),
                Err(error) => {
                    log::warn!("Cannot load PAL3 Skiing Note art: {error:#}");
                    None
                }
            }
        });
        Self {
            text,
            art,
            first_update: None,
            intro: NoteState::Opening(0.),
            result: None,
        }
    }

    pub(super) fn countdown_started(&self) -> bool {
        !self.intro.is_open()
    }

    pub(super) fn update_intro(&mut self, dt: f32, input: &dyn InputEngine) -> bool {
        // The HUD can publish 59 on dismissal, but that input must not reach the rider.
        let clock = self.first_update.get_or_insert_with(Instant::now);
        !self
            .intro
            .update(dt, clock.elapsed().as_millis(), note_dismiss_pressed(input))
    }

    pub(super) fn frozen_hud_time(&self) -> Option<f32> {
        self.result
            .as_ref()
            .filter(|result| result.modal.is_none())
            .map(|result| result.frozen_time)
    }

    pub(super) fn finish_coast(&self) -> Option<&FinishCoast> {
        self.result
            .as_ref()
            .and_then(|result| result.coast.as_ref())
    }

    pub(super) fn update_result(
        &mut self,
        dt: f32,
        input: &dyn InputEngine,
        assets: &AssetManager,
        session: &SkiingSession,
        previous_time: f32,
        course: Option<&SkiingCourse>,
    ) -> bool {
        let SkiingPhase::Finished { won, score } = session.phase() else {
            return false;
        };
        if let Some(result) = &mut self.result {
            let native_stopped = if let Some(course) = course {
                course.step_finish();
                course.finish_stopped()
            } else {
                true
            };
            return result.update(
                dt,
                Instant::now(),
                note_dismiss_pressed(input),
                native_stopped,
            );
        }
        let text = skiing_language(assets.vfs())
            .and_then(|language| {
                let labels = result_labels(&language, won)?;
                Ok(format_result(labels, score, result_names(session, won)))
            })
            .unwrap_or_else(|error| {
                log::warn!("Cannot localize PAL3 Skiing result: {error:#}");
                let labels = [
                    "滑雪",
                    if won { "完成" } else { "未完成" },
                    "宝物",
                    "无",
                    "分数",
                ];
                format_result(labels, score, result_names(session, won))
            });
        let timed_out = session.remaining_sec() == 0.;
        let frozen_time = if timed_out { 0. } else { previous_time };
        if let Some(course) = course {
            course.ensure_finish_state(!timed_out);
        }
        self.result = Some(SkiingResult::new(text, frozen_time, None));
        false
    }

    pub(super) fn draw(&mut self, ui: &imgui::Ui, textures: Option<&mut dyn TextureResolver>) {
        let display = ui.io().display_size;
        if display[0] <= 0. || display[1] <= 0. {
            return;
        }
        let (panel, text, inset, fit_text) = if let Some(result) = &mut self.result {
            if let Some(alpha) = result.fade.frame(None, true, false) {
                ui.get_background_draw_list()
                    .add_rect([0., 0.], display, [0., 0., 0., alpha])
                    .filled(true)
                    .build();
            }
            (
                result
                    .modal
                    .as_ref()
                    .and_then(|(_, note)| note.panel(RESULT_RECT)),
                &result.text,
                [6., 6.],
                true,
            )
        } else {
            (self.intro.panel(INTRO_RECT), &self.text, [6., 20.], false)
        };
        let Some(([l, t, r, b], show_text)) = panel else {
            return;
        };
        let [min, max] = hud_corners(display, [l, t, r, b]);
        let draw = ui.get_background_draw_list();
        let ids = self.art.as_ref().zip(textures).and_then(|(art, textures)| {
            art.iter()
                .map(|sprite| textures.resolve(i64::from(sprite.com_id())))
                .collect::<Option<Vec<_>>>()
        });
        if let Some(ids) = ids {
            for (id, [x, y, w, h]) in ids.into_iter().zip(note_rects([l, t, r - l, b - t])) {
                let [min, max] = hud_corners(display, [x, y, x + w, y + h]);
                draw.add_image(id, min, max).build();
            }
        } else {
            draw.add_rect(min, max, [0.12, 0.16, 0.2, 0.95])
                .filled(true)
                .build();
        }
        drop(draw);
        if show_text {
            ui.window("##skiing-note-text")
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
                    let scale =
                        super::ui_art::retail_font_scale(display[1] / 600., ui.current_font_size());
                    ui.set_window_font_scale(scale);
                    let [[x, y], [right, bottom]] = hud_corners(
                        display,
                        [l + inset[0], t + inset[1], r - inset[0], b - inset[1]],
                    );
                    if fit_text {
                        let [w, h] = ui.calc_text_size(text);
                        ui.set_window_font_scale(
                            scale * ((right - x) / w).min((bottom - y) / h).min(1.),
                        );
                    }
                    ui.get_window_draw_list().add_text(
                        [x, y],
                        [31. / 255., 251. / 255., 1., 1.],
                        text,
                    );
                    ui.set_window_font_scale(1.);
                });
        }
    }
}

fn hud_corners([width, height]: [f32; 2], [l, t, r, b]: [f32; 4]) -> [[f32; 2]; 2] {
    let (x, y) = (width / 800., height / 600.);
    [[l * x, t * y], [r * x, b * y]]
}

fn hud_digits(remaining: f32) -> [usize; 2] {
    // Keep the current digit through the exact second boundary (retail tests > 1000 ms).
    let seconds = if remaining > 0. {
        (remaining.floor() + 1.).min(59.) as usize
    } else {
        0
    };
    [seconds / 10, seconds % 10]
}

#[derive(Default)]
struct SnowballWarning {
    phase: usize,
    started: Option<Duration>,
}

impl SnowballWarning {
    fn update(&mut self, progress: f32, elapsed: Duration) -> Option<usize> {
        if progress < 0.5 {
            return None;
        }
        let started = *self.started.get_or_insert(elapsed);
        if (elapsed - started).as_millis() > 160 {
            self.phase ^= 1;
            self.started = None;
        }
        Some(self.phase)
    }
}

const HUD_TIMER_PATH: &str = "Skee/SkeeTimeBk.tga";
const HUD_WARNING_PATHS: [&str; 2] = ["Skee/sb0.tga", "Skee/sb1.tga"];

fn read_image(vfs: &mini_fs::MiniFs, relative_path: &str) -> Result<image::RgbaImage> {
    let path = format!("/basedata/basedata/{relative_path}");
    let bytes = vfs.read_to_end(&path)?;
    Ok(image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.into_rgba8())
}

fn upload_image(
    vfs: &mini_fs::MiniFs,
    uploader: &SpriteUploader,
    path: &str,
) -> Result<ComRc<ISprite>> {
    let image = read_image(vfs, path).with_context(|| format!("reading {path}"))?;
    let (width, height) = image.dimensions();
    uploader
        .upload(image.into_raw(), width, height)
        .with_context(|| format!("uploading {path}"))
}

struct SkiingHud {
    timer: ComRc<ISprite>,
    digits: Vec<ComRc<ISprite>>,
    warning: [ComRc<ISprite>; 2],
    warning_phase: SnowballWarning,
    clock: Instant,
}

impl SkiingHud {
    fn load(vfs: &mini_fs::MiniFs, uploader: &SpriteUploader) -> Result<Self> {
        let load = |name: &str| upload_image(vfs, uploader, &format!("SubGame/{name}"));
        Ok(Self {
            timer: load(HUD_TIMER_PATH)?,
            digits: (0..10)
                .map(|digit| load(&format!("Appraise/Number/{digit}.tga")))
                .collect::<Result<_>>()?,
            warning: [load(HUD_WARNING_PATHS[0])?, load(HUD_WARNING_PATHS[1])?],
            warning_phase: SnowballWarning::default(),
            clock: Instant::now(),
        })
    }

    fn draw(
        &mut self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        session: &SkiingSession,
        countdown_started: bool,
        frozen_time: Option<f32>,
    ) -> Result<()> {
        let display = ui.io().display_size;
        if display[0] <= 0. || display[1] <= 0. {
            return Ok(());
        }
        let resolve = |textures: &mut dyn TextureResolver, sprite: &ISprite| {
            textures
                .resolve(i64::from(sprite.com_id()))
                .context("resolving Skiing HUD sprite")
        };
        let timer = resolve(textures, &self.timer)?;
        let draw = ui.get_background_draw_list();
        let image = |texture, sprite: &ISprite, rect: [f32; 4]| {
            let [min, max] = hud_corners(display, rect);
            let (uv_min, uv_max) =
                super::ui_art::sprite_cropped_uvs(sprite, rect[2] - rect[0], rect[3] - rect[1]);
            draw.add_image(texture, min, max)
                .uv_min(uv_min)
                .uv_max(uv_max)
                .build();
        };
        image(timer, &self.timer, HUD_TIMER);
        if !countdown_started {
            return Ok(());
        }
        let warning = if frozen_time.is_none() {
            self.warning_phase
                .update(session.progress(), self.clock.elapsed())
        } else {
            None
        };
        let digits = hud_digits(frozen_time.unwrap_or_else(|| session.remaining_sec()));
        let tens = resolve(textures, &self.digits[digits[0]])?;
        let ones = resolve(textures, &self.digits[digits[1]])?;
        let warning = warning
            .map(|frame| resolve(textures, &self.warning[frame]).map(|texture| (texture, frame)))
            .transpose()?;

        image(tens, &self.digits[digits[0]], HUD_DIGITS[0]);
        image(ones, &self.digits[digits[1]], HUD_DIGITS[1]);
        if let Some((texture, frame)) = warning {
            image(texture, &self.warning[frame], HUD_WARNING);
        }
        Ok(())
    }
}

struct Track {
    points: Vec<(f32, Vec3)>,
    authored_positions: Vec<Vec3>,
}

#[derive(Clone, Copy)]
struct ChasePose {
    eye: Vec3,
    target: Vec3,
}

impl ChasePose {
    fn new(ground: Vec3, movement: Vec3) -> Self {
        let travel = Vec3::normalized(&movement);
        let heading = travel.z.clamp(-1., 1.).acos().copysign(travel.x);
        // Retail uses the full ground displacement (including slope) to resolve yaw.
        let (sin_yaw, cos_yaw) = (std::f32::consts::PI - heading).sin_cos();
        let (sin_pitch, cos_pitch) = CHASE_PITCH_DEGREES.to_radians().sin_cos();
        let forward = Vec3::new(sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch);
        let target = Vec3::add(&ground, &Vec3::new(0., CHASE_TARGET_HEIGHT, 0.));
        Self {
            eye: Vec3::sub(&target, &Vec3::scalar_mul(CHASE_DISTANCE, &forward)),
            target,
        }
    }

    fn apply(self, camera: &mut Camera) {
        camera
            .transform_mut()
            .set_position(&self.eye)
            .look_at(&self.target);
    }

    fn with_yaw_offset(self, degrees: u8) -> Self {
        if degrees == 0 {
            return self;
        }
        let (sin, cos) = f32::from(degrees).to_radians().sin_cos();
        let x = self.eye.x - self.target.x;
        let z = self.eye.z - self.target.z;
        Self {
            eye: Vec3::new(
                self.target.x + (x * cos - z * sin),
                self.eye.y,
                self.target.z + (x * sin + z * cos),
            ),
            target: self.target,
        }
    }
}

enum HalfwayOrbit {
    Waiting,
    Outbound(u8),
    Holding { since_ms: u128 },
    Returning(u8),
    Done,
}

impl HalfwayOrbit {
    fn publish_offset(&mut self, now_ms: u128) -> u8 {
        match *self {
            Self::Waiting | Self::Done => 0,
            Self::Outbound(previous) => {
                let degrees = previous + 1;
                *self = if degrees == HALFWAY_YAW_DEGREES {
                    Self::Holding { since_ms: now_ms }
                } else {
                    Self::Outbound(degrees)
                };
                degrees
            }
            Self::Holding { since_ms } => {
                if now_ms - since_ms > HALFWAY_HOLD_MS {
                    *self = Self::Returning(HALFWAY_YAW_DEGREES);
                }
                HALFWAY_YAW_DEGREES
            }
            Self::Returning(previous) => {
                let degrees = previous - 1;
                *self = if degrees == 0 {
                    Self::Done
                } else {
                    Self::Returning(degrees)
                };
                degrees
            }
        }
    }

    fn observe_progress(&mut self, progress: f32) {
        if matches!(self, Self::Waiting) && progress >= 0.5 {
            *self = Self::Outbound(0);
        }
    }
}

struct ChaseCamera {
    last_ground: Vec3,
    next_pose: ChasePose,
    halfway: HalfwayOrbit,
    clock: Instant,
}

impl ChaseCamera {
    fn new(track: &Track, session: &SkiingSession) -> Self {
        let (ground, _) = track.placement(session.progress(), session.player_lane(), 0.);
        let opening_direction = Vec3::sub(&track.points[1].1, &track.points[0].1);
        Self {
            last_ground: ground,
            next_pose: ChasePose::new(ground, opening_direction),
            halfway: HalfwayOrbit::Waiting,
            clock: Instant::now(),
        }
    }

    fn advance(&mut self, ground: Vec3, progress: f32) -> ChasePose {
        self.advance_at(ground, progress, self.clock.elapsed().as_millis())
    }

    fn advance_at(&mut self, ground: Vec3, progress: f32, now_ms: u128) -> ChasePose {
        // 0x52f540 publishes the camera before 0x52f548 advances the rider.
        let published = self
            .next_pose
            .with_yaw_offset(self.halfway.publish_offset(now_ms));
        self.halfway.observe_progress(progress);
        let movement = Vec3::sub(&ground, &self.last_ground);
        if movement.norm() > 0. {
            self.next_pose = ChasePose::new(ground, movement);
            self.last_ground = ground;
        }
        published
    }
}

impl Track {
    fn load(vfs: &mini_fs::MiniFs) -> Result<Self> {
        let bytes = vfs.read_to_end(LOOSE_TRACK).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                vfs.read_to_end(PACKED_TRACK)
            } else {
                Err(error)
            }
        })?;
        Self::parse(std::str::from_utf8(&bytes)?)
    }

    fn parse(text: &str) -> Result<Self> {
        let mut points = Vec::<(f32, Vec3)>::new();
        let mut count = None;
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            match fields.next() {
                Some("*MESH_NUMVERTEX") => {
                    ensure!(count.is_none(), "multiple meshes in the Skiing track");
                    count = Some(
                        fields
                            .next()
                            .context("missing Skiing vertex count")?
                            .parse::<usize>()?,
                    );
                }
                Some("*MESH_VERTEX") => {
                    let index = fields
                        .next()
                        .context("missing Skiing vertex index")?
                        .parse::<usize>()?;
                    ensure!(index == points.len(), "out-of-order Skiing vertex {index}");
                    let mut coordinate = || -> Result<f32> {
                        let value = fields
                            .next()
                            .context("missing Skiing coordinate")?
                            .parse::<f32>()?;
                        ensure!(value.is_finite(), "non-finite Skiing coordinate");
                        Ok(value)
                    };
                    let (x, y, z) = (coordinate()?, coordinate()?, coordinate()?);
                    // Native ASE importer 0x52daa3–0x52dad1 swaps Y/Z and negates ASE Y.
                    let point = Vec3::new(x, z, -y);
                    let distance = points.last().map_or(0., |(distance, last)| {
                        *distance + Vec3::sub(&point, last).norm()
                    });
                    ensure!(distance.is_finite(), "Skiing track length overflow");
                    points.push((distance, point));
                }
                _ => (),
            }
        }
        ensure!(count == Some(points.len()), "incomplete Skiing track");
        ensure!(
            points.last().is_some_and(|(distance, _)| *distance > 0.),
            "empty Skiing track"
        );
        let authored_positions = points.iter().map(|(_, position)| *position).collect();
        points.dedup_by(|a, b| a.0 == b.0);
        Ok(Self {
            points,
            authored_positions,
        })
    }

    fn treasure_positions(
        &self,
        cover_mode: bool,
        rider_height: f32,
        mut seed: u32,
    ) -> [Option<Vec3>; SKIING_TREASURE_IDS.len()] {
        if cover_mode {
            return [None; SKIING_TREASURE_IDS.len()];
        }
        let height = rider_height as i32;
        std::array::from_fn(|slot| {
            seed = seed.wrapping_mul(214_013).wrapping_add(2_531_011);
            let draw = ((seed >> 16) & 0x7fff) as usize;
            let index = 100 + draw % self.authored_positions.len();
            // Retail reads past the allocation for the last 100 remainders.
            let Some(point) = self.authored_positions.get(index) else {
                log::warn!("Skiing treasure slot {slot} drew out-of-range track sample {index}");
                return None;
            };
            let y = f64::from(point.y) + f64::from(height) + f64::from(height / 3);
            Some(Vec3::new(point.x, y as f32, point.z))
        })
    }

    fn length(&self) -> f32 {
        self.points.last().unwrap().0
    }

    /// Native track lookup (`0x52dc40`): returns the first sample with `at >= distance`,
    /// or `None` when `distance < 0` or `distance > track.length()`.
    fn sample_at_or_after(&self, distance: f32) -> Option<(f32, Vec3)> {
        if !distance.is_finite() || distance < 0. || distance > self.length() {
            return None;
        }
        let index = self.points.partition_point(|(at, _)| *at < distance);
        self.points.get(index).copied()
    }

    fn snowball_seed_at_distance(&self, crossing_distance: f32) -> SkiingSnowballPose {
        let (distance, position) = self
            .sample_at_or_after(crossing_distance)
            .unwrap_or_else(|| *self.points.last().unwrap());
        SkiingSnowballPose { distance, position }
    }

    fn advance_snowball(
        &self,
        ball: SkiingSnowballPose,
        frame_ticks: f32,
    ) -> Option<SkiingSnowballPose> {
        let (_, target) = self.sample_at_or_after(ball.distance)?;
        let direction = normalize_track_dir(Vec3::sub(&target, &ball.position));
        let travel = f64::from(RETAIL_SNOWBALL_SPEED) * f64::from(frame_ticks);
        let step = |at, toward| (f64::from(at) + f64::from(toward) * travel) as f32;
        let position = Vec3::new(
            step(ball.position.x, direction.x),
            step(ball.position.y, direction.y),
            step(ball.position.z, direction.z),
        );
        let dx = f64::from(position.x) - f64::from(ball.position.x);
        let dy = f64::from(position.y) - f64::from(ball.position.y);
        let dz = f64::from(position.z) - f64::from(ball.position.z);
        let distance = (f64::from(ball.distance) + (dx * dx + dy * dy + dz * dz).sqrt()) as f32;
        Some(SkiingSnowballPose { distance, position })
    }

    fn sample(&self, progress: f32) -> Vec3 {
        let distance = progress * self.length();
        let next = self
            .points
            .partition_point(|(at, _)| *at <= distance)
            .clamp(1, self.points.len() - 1);
        let (start, a) = &self.points[next - 1];
        let (end, b) = &self.points[next];
        Vec3::add(
            a,
            &Vec3::scalar_mul((distance - start) / (end - start), &Vec3::sub(b, a)),
        )
    }

    fn placement(&self, progress: f32, lane: f32, height: f32) -> (Vec3, Vec3) {
        let center = self.sample(progress);
        let ahead = self.sample(progress + 0.006);
        let right = Vec3::normalized(&Vec3::new(ahead.z - center.z, 0., center.x - ahead.x));
        let mut position = Vec3::add(&center, &Vec3::scalar_mul(lane * LANE_WIDTH, &right));
        position.y += height;
        (position, Vec3::add(&position, &Vec3::sub(&ahead, &center)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RiderPose {
    Glide,
    Jump,
    Recover,
    IdleVariation,
    Stumble,
    Resume,
    Stopped,
}

impl RiderPose {
    fn loops(self) -> bool {
        matches!(self, Self::Glide | Self::Recover | Self::Stopped)
    }

    #[cfg(test)]
    fn next(
        self,
        airborne: bool,
        stumbling: bool,
        clip_finished: bool,
        idle: impl FnOnce() -> Self,
    ) -> Self {
        if stumbling {
            return Self::Stumble;
        }
        match self {
            Self::Jump if !airborne && clip_finished => Self::Recover,
            Self::Jump => Self::Jump,
            _ if airborne => Self::Jump,
            Self::Stumble => Self::Resume,
            Self::Resume if clip_finished => Self::Glide,
            Self::Glide | Self::IdleVariation | Self::Recover if clip_finished => idle(),
            _ => self,
        }
    }
}

#[derive(Clone, Copy)]
struct IdleVariation {
    interval_ms: u128,
    started_ms: Option<u128>,
}

impl IdleVariation {
    fn new(roll: u16) -> Self {
        Self {
            interval_ms: u128::from(roll % 2600),
            started_ms: None,
        }
    }

    fn on_clip_end(&mut self, now_ms: u128, mut random: impl FnMut() -> u16) -> RiderPose {
        let started_ms = *self.started_ms.get_or_insert(now_ms);
        if now_ms - started_ms <= self.interval_ms {
            return RiderPose::Glide;
        }
        self.started_ms = None;
        self.interval_ms = 1000 + u128::from(random() % 2600);
        match (random() % 300) / 100 {
            0 => RiderPose::Glide,
            1 => RiderPose::IdleVariation,
            _ => RiderPose::Recover,
        }
    }
}

fn rider_random() -> u16 {
    rand::random::<u16>() & 0x7fff
}

#[derive(Clone, Copy)]
struct SkiingBox {
    center: Vec3,
    size: Vec3,
}

impl SkiingBox {
    fn from_bounds(min: Vec3, max: Vec3) -> Self {
        Self {
            center: Vec3::scalar_mul(0.5, &Vec3::add(&min, &max)),
            size: Vec3::sub(&max, &min),
        }
    }

    fn translated(self, origin: Vec3) -> Self {
        Self {
            center: Vec3::add(&self.center, &origin),
            ..self
        }
    }

    fn intersects(self, other: Self) -> bool {
        let delta = Vec3::sub(&self.center, &other.center);
        // Both retail Skiing boxes are translated without rotating their axes.
        // The native test rounds the center difference to f32 but not the sum of radii.
        [
            (delta.x, self.size.x, other.size.x),
            (delta.y, self.size.y, other.size.y),
            (delta.z, self.size.z, other.size.z),
        ]
        .into_iter()
        .all(|(delta, a, b)| f64::from(delta.abs()) <= (f64::from(a) + f64::from(b)) * 0.5)
    }
}

struct Rider {
    entity: ComRc<IEntity>,
    glide: ComRc<IAnimatedMeshComponent>,
    jump: ComRc<IAnimatedMeshComponent>,
    recovery: ComRc<IAnimatedMeshComponent>,
    idle_variation: ComRc<IAnimatedMeshComponent>,
    stumble: ComRc<IAnimatedMeshComponent>,
    resume: ComRc<IAnimatedMeshComponent>,
    stopped: ComRc<IAnimatedMeshComponent>,
    pose: Cell<RiderPose>,
    idle_timer: Cell<IdleVariation>,
    clock_start: Instant,
}

impl Rider {
    fn load(assets: &AssetManager) -> Result<Self> {
        let entity = CoreEntity::create("Skiing rider".into(), true);
        let load = |clip| {
            let mesh = assets
                .load_role_anim(entity.clone(), "101", clip)
                .with_context(|| format!("cannot load PAL3 Skiing rider action {clip}"))?;
            ensure!(
                mesh.inner::<AnimatedMeshComponent>()
                    .model_bounds()
                    .is_some(),
                "missing PAL3 Skiing rider bounds for {clip}"
            );
            Ok::<_, anyhow::Error>(mesh)
        };
        let glide = load("h02")?;
        let recovery = load("h04")?;
        // Retail emits `over` at the loop boundary even for clips without authored markers.
        for (name, clip) in [("h02", &glide), ("h04", &recovery)] {
            let mesh = clip.inner::<AnimatedMeshComponent>();
            let end = mesh
                .morph_animation_length()
                .with_context(|| format!("missing PAL3 Skiing {name} animation length"))?;
            mesh.set_animation_events(vec![AnimationEvent::new("over".into(), end)]);
            mesh.set_capture_animation_events(true);
        }
        let rider = Self {
            glide,
            jump: load("h05")?,
            recovery,
            idle_variation: load("h03")?,
            stumble: load("h06")?,
            resume: load("h01")?,
            stopped: load("c01")?,
            entity,
            pose: Cell::new(RiderPose::Glide),
            idle_timer: Cell::new(IdleVariation::new(rider_random())),
            clock_start: Instant::now(),
        };
        rider.play(RiderPose::Glide);
        Ok(rider)
    }

    fn clip(&self, pose: RiderPose) -> &ComRc<IAnimatedMeshComponent> {
        match pose {
            RiderPose::Glide => &self.glide,
            RiderPose::Jump => &self.jump,
            RiderPose::Recover => &self.recovery,
            RiderPose::IdleVariation => &self.idle_variation,
            RiderPose::Stumble => &self.stumble,
            RiderPose::Resume => &self.resume,
            RiderPose::Stopped => &self.stopped,
        }
    }

    fn collision_box(&self, pose: RiderPose) -> SkiingBox {
        let (min, max) = self
            .clip(pose)
            .inner::<AnimatedMeshComponent>()
            .model_bounds()
            .expect("Skiing rider bounds validated on load");
        // Undo the MV3 render conversion; retail does not rotate this box with the rider.
        SkiingBox::from_bounds(
            Vec3::new(-max.x, min.y, -max.z),
            Vec3::new(-min.x, max.y, -min.z),
        )
    }

    fn play(&self, pose: RiderPose) {
        let clip = self.clip(pose);
        clip.set_hold_enabled(false);
        clip.set_loop_playback(pose.loops());
        self.entity.add_component(
            IAnimatedMeshComponent::uuid(),
            clip.query_interface::<IComponent>().unwrap(),
        );
        clip.play(true);
        self.pose.set(pose);
    }

    fn clip_finished(&self) -> bool {
        let current = self.pose.get();
        let clip = self.clip(current).inner::<AnimatedMeshComponent>();
        if current.loops() {
            std::iter::from_fn(|| clip.pop_animation_event()).any(|event| event.name == "over")
        } else {
            clip.morph_animation_state() == MorphAnimationState::Finished
        }
    }

    fn advance_idle_variation(&self, now_ms: u128, random: impl FnMut() -> u16) {
        let current = self.pose.get();
        let mut timer = self.idle_timer.get();
        let next = timer.on_clip_end(now_ms, random);
        self.idle_timer.set(timer);
        if next != current {
            self.play(next);
        }
    }

    #[cfg(test)]
    fn update_at(
        &self,
        airborne: bool,
        stumbling: bool,
        now_ms: u128,
        random: impl FnMut() -> u16,
    ) {
        let current = self.pose.get();
        let finished = self.clip_finished();
        let next = current.next(airborne, stumbling, finished, || {
            let mut timer = self.idle_timer.get();
            let pose = timer.on_clip_end(now_ms, random);
            self.idle_timer.set(timer);
            pose
        });
        if next != current {
            self.play(next);
        }
    }
}

fn normalize_track_dir(delta: Vec3) -> Vec3 {
    let (x, y, z) = (f64::from(delta.x), f64::from(delta.y), f64::from(delta.z));
    let length = (x * x + y * y + z * z).sqrt();
    // Retail Normalize points up at near-zero length (`< 0.005`), and the step is never clamped.
    if length < f64::from(0.005_f32) {
        Vec3::UP
    } else {
        Vec3::new(
            (x / length) as f32,
            (y / length) as f32,
            (z / length) as f32,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RiderMoveState {
    Glide,
    Stumble,
    Jump,
    Finish,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NativeStepOutcome {
    collected_treasure: Option<usize>,
    reached_finish: bool,
    caught_by_snowball: bool,
}

/// Native PAL3 `Skee_man` rider travel and state machine (`0x5309a0`–`0x531c7f`).
struct NativeRider {
    ground_pos: Vec3,
    prev_pos: Vec3,
    prev_prev_pos: Vec3,
    direction: Vec3,
    route_distance: f32,
    speed: f32,
    state: RiderMoveState,
    prior_state: RiderMoveState,
    jump_ready: bool,
    jump_ascending: bool,
    jump_offset: f32,
    max_jump_offset: f32,
    jump_speed: f32,
    jump_y: f32,
    stumble_braking: bool,
    stumble_done: bool,
    halfway_reached: bool,
    halfway_crossing: f32,
    ended: bool,
    default_pose: bool,
}

impl NativeRider {
    fn new(track: &Track, rider_height: f32) -> Self {
        let start = track.points[0].1;
        let max_jump_offset = (f64::from(rider_height) * f64::from(1.0_f32 / 3.0_f32)
            + f64::from(rider_height)) as f32;
        Self {
            ground_pos: start,
            prev_pos: start,
            prev_prev_pos: start,
            direction: Vec3::new(0., 0., -0.001),
            route_distance: 0.,
            speed: RETAIL_RIDER_BASE_SPEED,
            state: RiderMoveState::Glide,
            prior_state: RiderMoveState::Glide,
            jump_ready: true,
            jump_ascending: true,
            jump_offset: 0.,
            max_jump_offset,
            jump_speed: RETAIL_RIDER_JUMP_SPEED,
            jump_y: start.y,
            stumble_braking: true,
            stumble_done: false,
            halfway_reached: false,
            halfway_crossing: 0.,
            ended: false,
            default_pose: false,
        }
    }

    fn set_state(&mut self, next: RiderMoveState) {
        self.prior_state = self.state;
        self.state = next;
    }

    fn contact_origin(&self) -> Vec3 {
        let y = if self.state == RiderMoveState::Jump {
            self.jump_y
        } else {
            self.ground_pos.y
        };
        Vec3::new(self.ground_pos.x, y, self.ground_pos.z)
    }

    fn render_position(&self) -> Vec3 {
        let origin = self.contact_origin();
        Vec3::new(origin.x, origin.y + 4., origin.z)
    }

    fn look_direction(&self, track: &Track) -> Vec3 {
        if self.route_distance == 0. {
            Vec3::sub(&track.points[1].1, &track.points[0].1)
        } else {
            self.direction
        }
    }

    fn jump_height(&self) -> f32 {
        if self.state == RiderMoveState::Jump {
            (self.jump_y - self.ground_pos.y).max(0.)
        } else {
            0.
        }
    }

    fn progress(&self, track: &Track) -> f32 {
        (self.route_distance / track.length()).clamp(0., 1.)
    }

    fn enter_finish(&mut self, rider: &Rider) {
        if self.state != RiderMoveState::Finish {
            self.set_state(RiderMoveState::Finish);
            if rider.pose.get() != RiderPose::Glide && !self.default_pose {
                rider.play(RiderPose::Glide);
            }
        }
    }

    fn step_finish_decel(&mut self, delta_ticks: f32, rider: &Rider) {
        if self.speed > 0. {
            let next = f64::from(self.speed) - RETAIL_RIDER_FINISH_DECEL * f64::from(delta_ticks);
            if next < 0. {
                self.speed = 0.;
                self.default_pose = true;
                if rider.pose.get() != RiderPose::Stopped {
                    rider.play(RiderPose::Stopped);
                }
            } else {
                self.speed = next as f32;
            }
        } else if !self.default_pose {
            self.default_pose = true;
            if rider.pose.get() != RiderPose::Stopped {
                rider.play(RiderPose::Stopped);
            }
        }
    }

    /// Post-finish coast (`0x5310c0` + `0x5312d4`): timeout continues coasting along the track
    /// while decelerating; route-end and snowball-catch (`ended == true`) brake in place.
    fn step_finish(&mut self, delta_ticks: f32, track: &Track, rider: &Rider) {
        self.enter_finish(rider);
        self.step_finish_decel(delta_ticks, rider);
        if self.ended || self.speed <= 0. {
            return;
        }
        let Some((_, target)) = track.sample_at_or_after(self.route_distance) else {
            self.halfway_reached = false;
            self.ended = true;
            return;
        };
        self.advance_along_track(target, delta_ticks);
    }

    fn advance_along_track(&mut self, target: Vec3, delta_ticks: f32) {
        self.direction = normalize_track_dir(Vec3::sub(&target, &self.ground_pos));
        self.prev_prev_pos = self.prev_pos;
        self.prev_pos = self.ground_pos;
        let travel = f64::from(self.speed) * f64::from(delta_ticks);
        let step = |at, toward| (f64::from(at) + f64::from(toward) * travel) as f32;
        self.ground_pos = Vec3::new(
            step(self.ground_pos.x, self.direction.x),
            step(self.ground_pos.y, self.direction.y),
            step(self.ground_pos.z, self.direction.z),
        );
        let dx = f64::from(self.prev_pos.x) - f64::from(self.ground_pos.x);
        let dy = f64::from(self.prev_pos.y) - f64::from(self.ground_pos.y);
        let dz = f64::from(self.prev_pos.z) - f64::from(self.ground_pos.z);
        self.route_distance =
            (f64::from(self.route_distance) + (dx * dx + dy * dy + dz * dz).sqrt()) as f32;
    }

    /// Native obstacle-clearance repositioner (`0x531160`): snaps `ground_pos` to
    /// `sample_at_or_after(route_distance)` and returns `false` if past the end of the route.
    fn reposition_to_route(&mut self, track: &Track, rider: &Rider) -> bool {
        let Some((_, sample_pos)) = track.sample_at_or_after(self.route_distance) else {
            self.halfway_reached = false;
            self.ended = true;
            self.enter_finish(rider);
            return false;
        };
        self.direction = normalize_track_dir(Vec3::sub(&sample_pos, &self.ground_pos));
        self.prev_prev_pos = self.prev_pos;
        self.prev_pos = self.ground_pos;
        self.ground_pos = sample_pos;
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        delta_ticks: f32,
        input: SkiingInput,
        track: &Track,
        rider: &Rider,
        obstacle_boxes: &[SkiingBox],
        treasure_boxes: &[Option<SkiingBox>],
        snowball: Option<(f32, f64)>,
        now_ms: u128,
        random: impl FnMut() -> u16,
    ) -> NativeStepOutcome {
        // 1. State pre-step (0x531294..0x5312d4)
        match self.state {
            RiderMoveState::Stumble => {
                if !self.stumble_done {
                    let delta = f64::from(delta_ticks) * f64::from(RETAIL_RIDER_ACCEL_RATE);
                    if self.stumble_braking {
                        let next = f64::from(self.speed) - delta;
                        self.speed = next as f32;
                        if next <= 0. {
                            self.stumble_braking = false;
                            rider.play(RiderPose::Resume);
                            self.set_state(RiderMoveState::Glide);
                        }
                    } else {
                        let next = f64::from(self.speed) + delta;
                        self.speed = next as f32;
                        if next >= f64::from(RETAIL_RIDER_BASE_SPEED) {
                            self.speed = RETAIL_RIDER_BASE_SPEED;
                            self.stumble_braking = true;
                            self.stumble_done = true;
                        }
                        self.jump_ready = true;
                    }
                }
            }
            RiderMoveState::Jump => {
                let step = f64::from(delta_ticks) * f64::from(self.jump_speed);
                if self.jump_ascending {
                    let offset = f64::from(self.jump_offset) + step;
                    self.jump_offset = offset as f32;
                    self.jump_y = (offset + f64::from(self.ground_pos.y)) as f32;
                    if offset >= f64::from(self.max_jump_offset) {
                        self.jump_ascending = false;
                    }
                } else {
                    self.jump_y = (f64::from(self.jump_y) - step) as f32;
                    self.jump_speed =
                        (f64::from(self.jump_speed) + f64::from(RETAIL_RIDER_JUMP_GRAVITY)) as f32;
                    if f64::from(self.jump_y) <= f64::from(self.ground_pos.y) {
                        self.jump_y = self.ground_pos.y;
                        self.jump_ascending = true;
                        self.jump_ready = true;
                        self.jump_offset = 0.;
                        self.jump_speed = RETAIL_RIDER_JUMP_SPEED;
                        self.set_state(RiderMoveState::Glide);
                    }
                }
            }
            RiderMoveState::Finish => self.step_finish_decel(delta_ticks, rider),
            RiderMoveState::Glide => {}
        }

        // 2. Ended gate (0x5312d4)
        if self.ended {
            return NativeStepOutcome::default();
        }

        // 3. Track sample lookup & end-of-route gate (0x5312f3, 0x52dc40)
        let Some((_, target)) = track.sample_at_or_after(self.route_distance) else {
            self.halfway_reached = false;
            self.ended = true;
            self.enter_finish(rider);
            return NativeStepOutcome {
                reached_finish: true,
                ..Default::default()
            };
        };

        // 4. 3D track-directed movement integration (0x531339..0x531477)
        self.advance_along_track(target, delta_ticks);

        // 5. Jump admission (0x5316ac..0x531712)
        if self.state == RiderMoveState::Glide && input.jump {
            self.jump_speed = RETAIL_RIDER_JUMP_SPEED;
            self.jump_y = self.ground_pos.y;
            self.jump_ready = false;
            self.jump_ascending = true;
            self.jump_offset = 0.;
            self.set_state(RiderMoveState::Jump);
            rider.play(RiderPose::Jump);
        }

        // 6. Jump recovery & idle variation (0x531713..0x531856)
        let clip_finished = rider.clip_finished();
        if self.prior_state == RiderMoveState::Jump && clip_finished {
            rider.play(RiderPose::Recover);
            self.prior_state = RiderMoveState::Glide;
        } else if self.state == RiderMoveState::Glide
            && self.prior_state == RiderMoveState::Glide
            && clip_finished
        {
            rider.advance_idle_variation(now_ms, random);
        }

        // 7. Halfway speed boost (0x531857..0x53189c)
        if self.state == RiderMoveState::Glide && self.halfway_reached && input.accel > 0. {
            let boosted = f64::from(self.speed) + f64::from(RETAIL_RIDER_BOOST_STEP);
            self.speed = (boosted as f32).min(RETAIL_RIDER_MAX_SPEED);
        }

        // 8. Stumble recovery & obstacle-clearance repositioner (0x53189d..0x5319a4)
        if self.prior_state == RiderMoveState::Stumble {
            if clip_finished {
                self.prior_state = RiderMoveState::Glide;
                rider.play(RiderPose::Glide);
            }
            let ground_box = rider
                .collision_box(rider.pose.get())
                .translated(self.ground_pos);
            if let Some(hit_obs) = obstacle_boxes
                .iter()
                .find(|obs| ground_box.intersects(**obs))
            {
                let max_dim = hit_obs.size.x.max(hit_obs.size.y).max(hit_obs.size.z);
                self.route_distance =
                    (f64::from(self.route_distance) + 2. * f64::from(max_dim)) as f32;
                if !self.reposition_to_route(track, rider) {
                    return NativeStepOutcome {
                        reached_finish: true,
                        ..Default::default()
                    };
                }
            }
        }

        // 9. Passive speed recovery (0x5319a5..0x5319dd)
        if !matches!(self.state, RiderMoveState::Stumble | RiderMoveState::Finish)
            && self.speed < RETAIL_RIDER_BASE_SPEED
        {
            self.speed = (f64::from(self.speed) + f64::from(RETAIL_RIDER_ACCEL_RATE)) as f32;
        }

        // 10. Ordinary obstacle & treasure contact scan (0x5319de..0x531b19)
        let mut collected_treasure = None;
        if !matches!(self.state, RiderMoveState::Stumble | RiderMoveState::Finish) {
            let rider_box = rider
                .collision_box(rider.pose.get())
                .translated(self.contact_origin());
            if obstacle_boxes.iter().any(|obs| rider_box.intersects(*obs)) {
                self.set_state(RiderMoveState::Stumble);
                self.stumble_done = false;
                self.stumble_braking = true;
                rider.play(RiderPose::Stumble);
            }
            collected_treasure = treasure_boxes
                .iter()
                .enumerate()
                .find_map(|(index, box_opt)| {
                    box_opt
                        .is_some_and(|target| rider_box.intersects(target))
                        .then_some(index)
                });
        }

        // 11. Snowball catch test (0x531b1a..0x531b3e, 0x530f20)
        if self.halfway_reached {
            if let Some((ball_dist, radius)) = snowball {
                if (f64::from(self.route_distance) - f64::from(ball_dist)).abs() < radius {
                    self.ended = true;
                    self.enter_finish(rider);
                    return NativeStepOutcome {
                        collected_treasure,
                        caught_by_snowball: true,
                        ..Default::default()
                    };
                }
            }
        }

        // 12. Halfway trigger (0x531b47..0x531b9b)
        if !self.halfway_reached
            && f64::from(self.route_distance) >= f64::from(track.length()) * 0.5
        {
            self.halfway_reached = true;
            self.halfway_crossing = self.route_distance;
        }

        NativeStepOutcome {
            collected_treasure,
            ..Default::default()
        }
    }
}

struct SkiingFrameClock {
    frame_deltas: [f32; SKIING_FRAME_WINDOW],
    next: usize,
    warmed_up: bool,
    ticks: f32,
}

impl SkiingFrameClock {
    fn new() -> Self {
        Self {
            frame_deltas: [0.; SKIING_FRAME_WINDOW],
            next: 0,
            warmed_up: false,
            ticks: 1.,
        }
    }

    fn sample(&mut self, delta_sec: f32) {
        // The Skiing dispatcher passes uncapped frame seconds to 0x52f350.
        self.frame_deltas[self.next] = delta_sec;
        self.next += 1;
        if self.next == SKIING_FRAME_WINDOW {
            self.next = 0;
            self.warmed_up = true;
        }
        self.ticks = if self.warmed_up {
            let total: f32 = self.frame_deltas.iter().copied().sum();
            (f64::from(total) / SKIING_FRAME_WINDOW as f64
                * f64::from(RETAIL_RIDER_TICKS_PER_SECOND)) as f32
        } else {
            1.
        };
    }
}

fn advance_treasure_yaw(yaw_deg: f32, frame_ticks: f32) -> f32 {
    // Retail compares the unrounded x87 sum, then discards any overshoot.
    let yaw = f64::from(yaw_deg) + 6. * f64::from(frame_ticks);
    if yaw < 360. { yaw as f32 } else { 0. }
}

pub(crate) struct SkiingCourse {
    scene: ComRc<IScene>,
    track: Track,
    chase: RefCell<ChaseCamera>,
    hud: Option<SkiingHud>,
    skier: ComRc<IEntity>,
    rider: Rider,
    native: RefCell<NativeRider>,
    snowball: ComRc<IEntity>,
    snowball_catch: SkiingSnowballCatch,
    obstacles: Vec<ComRc<IEntity>>,
    obstacle_boxes: Vec<SkiingBox>,
    treasures: Vec<ComRc<IEntity>>,
    treasure_boxes: Vec<Option<SkiingBox>>,
    frame_clock: SkiingFrameClock,
    treasure_yaw_deg: f32,
}

impl SkiingCourse {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        session: &SkiingSession,
    ) -> Result<Self> {
        Self::enter_with_treasure_seed(assets, scenes, session, || {
            // Vary story placements without advancing the host gameplay RNG.
            let mut bytes = [0; 4];
            OsRng
                .try_fill_bytes(&mut bytes)
                .context("cannot seed PAL3 Skiing treasure placement")?;
            Ok(u32::from_le_bytes(bytes))
        })
    }

    fn enter_with_treasure_seed(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
        session: &SkiingSession,
        treasure_seed: impl FnOnce() -> Result<u32>,
    ) -> Result<Self> {
        let track = Track::load(assets.vfs()).context("cannot read PAL3 Skiing track")?;
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(Rc::new(crate::openpal3::presentation::Pal3ScenePreparer));
        scene.set_lighting(radiance::scene::SceneLighting::new([1.; 3], Vec::new()));
        scene.add_entity(assets.load_minigame_model(TERRAIN)?);
        let skier = assets.load_minigame_model("SubGame/Skee/Weapon/J13.POL")?;
        let rider = Rider::load(assets)?;
        rider
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 3., 0.));
        skier.attach(rider.entity.clone());
        scene.add_entity(skier.clone());
        let snowball = assets.load_minigame_model(&format!("{ROOT}/Ball/Ball.POL"))?;
        let snowball_mesh = snowball
            .get_component(IStaticMeshComponent::uuid())
            .context("missing Skiing snowball mesh")?;
        let (min, max) = snowball_mesh
            .inner::<StaticMeshComponent>()
            .model_bounds()
            .context("missing Skiing snowball bounds")?;
        let size = Vec3::sub(&max, &min);
        let (x, y, z) = (f64::from(size.x), f64::from(size.y), f64::from(size.z));
        let snowball_catch = SkiingSnowballCatch {
            radius: (x * x + y * y + z * z).sqrt() * 0.5,
            track_units_per_race_unit: f64::from(track.length()) / f64::from(SKIING_COURSE_LENGTH),
        };
        scene.add_entity(snowball.clone());
        let load = |name: String| -> Result<_> {
            let entity = assets
                .load_minigame_model(&name)
                .with_context(|| name.clone())?;
            scene.add_entity(entity.clone());
            Ok(entity)
        };
        // Retail uses raw ASE indices and starts one stride past sample 300.
        let obstacle_stride = track
            .authored_positions
            .len()
            .checked_sub(1560)
            .context("Skiing track is too short for retail obstacle placement")?
            / SKIING_OBSTACLE_COUNT;
        let obstacles = (0..SKIING_OBSTACLE_COUNT)
            .map(|index| load(format!("{ROOT}/Obstruct/obstruct{index}.POL")))
            .collect::<Result<Vec<_>>>()?;
        let obstacle_boxes = obstacles
            .iter()
            .enumerate()
            .map(|(slot, model)| {
                let mesh = model
                    .get_component(IStaticMeshComponent::uuid())
                    .context("missing Skiing obstacle mesh")?;
                let (min, max) = mesh
                    .inner::<StaticMeshComponent>()
                    .model_bounds()
                    .context("missing Skiing obstacle bounds")?;
                let position = track.authored_positions[300 + (slot + 1) * obstacle_stride];
                model.transform().borrow_mut().set_position(&position);
                Ok(SkiingBox::from_bounds(min, max).translated(position))
            })
            .collect::<Result<Vec<_>>>()?;
        let treasures = (0..session.treasures().len())
            .map(|index| load(format!("{ROOT}/Treasure/Treasure{index}.POL")))
            .collect::<Result<Vec<_>>>()?;
        let glide = rider.collision_box(RiderPose::Glide);
        let cover_mode = session.is_cover_mode();
        let seed = if cover_mode { 0 } else { treasure_seed()? };
        let treasure_positions = track.treasure_positions(cover_mode, glide.size.y, seed);
        let stats = assets.stats_data();
        let treasure_boxes = session
            .treasures()
            .iter()
            .zip(treasure_positions)
            .map(|(treasure, position)| {
                let Some(position) = position else {
                    return Ok(None);
                };
                // Retail queries the item-table POL, not the course's decorative prop.
                let item = stats.item(treasure.item_id).with_context(|| {
                    format!("missing Skiing treasure item {}", treasure.item_id)
                })?;
                let path = format!("/basedata/basedata/Item/{0}/{0}.pol", item.model);
                let file = assets
                    .vfs()
                    .open(&path)
                    .with_context(|| format!("cannot open Skiing treasure model {path}"))?;
                let model = fileformats::pol::read_pol(&mut BufReader::new(file))
                    .with_context(|| format!("cannot read Skiing treasure bounds from {path}"))?;
                let [mesh] = model.meshes.as_slice() else {
                    anyhow::bail!("expected a single Skiing treasure mesh in {path}");
                };
                let min = &mesh.aabb_min;
                let max = &mesh.aabb_max;
                Ok(Some(
                    SkiingBox::from_bounds(
                        Vec3::new(min.x, min.y, min.z),
                        Vec3::new(max.x, max.y, max.z),
                    )
                    .translated(position),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        {
            let mut camera = scene.camera_mut();
            camera.set_perspective_longest_axis_half_tan(CHASE_HALF_FOV_DEGREES.to_radians().tan());
            camera.set_clip_planes(50., 6000.);
        }
        let chase = RefCell::new(ChaseCamera::new(&track, session));
        let native = RefCell::new(NativeRider::new(&track, glide.size.y));
        let course = Self {
            scene,
            track,
            chase,
            hud: None,
            skier,
            rider,
            native,
            snowball,
            snowball_catch,
            obstacles,
            obstacle_boxes,
            treasures,
            treasure_boxes,
            frame_clock: SkiingFrameClock::new(),
            treasure_yaw_deg: 0.,
        };
        for (entity, position) in course.treasures.iter().zip(treasure_positions) {
            if let Some(position) = position {
                entity.transform().borrow_mut().set_position(&position);
            }
        }
        course.update(session);
        scenes.push_scene(course.scene.clone());
        Ok(course)
    }

    fn place(&self, entity: &ComRc<IEntity>, distance: f32, lane: f32, height: f32) -> Vec3 {
        let (position, target) =
            self.track
                .placement(distance / SKIING_COURSE_LENGTH, lane, height);
        entity
            .transform()
            .borrow_mut()
            .set_position(&position)
            .look_at(&target);
        position
    }

    pub(super) fn tick(&self, session: &mut SkiingSession, delta_sec: f32, input: SkiingInput) {
        self.tick_at(session, delta_sec, input, Instant::now());
    }

    pub(super) fn sample_frame(&mut self, delta_sec: f32) {
        self.frame_clock.sample(delta_sec);
    }

    pub(super) fn advance_treasure_spin(&mut self) {
        self.treasure_yaw_deg = advance_treasure_yaw(self.treasure_yaw_deg, self.frame_clock.ticks);
    }

    pub(super) fn ensure_finish_state(&self, stop_in_place: bool) {
        let mut native = self.native.borrow_mut();
        if stop_in_place {
            native.ended = true;
        }
        native.enter_finish(&self.rider);
    }

    pub(super) fn step_finish(&self) {
        self.native
            .borrow_mut()
            .step_finish(self.frame_clock.ticks, &self.track, &self.rider);
    }

    pub(super) fn finish_stopped(&self) -> bool {
        let native = self.native.borrow();
        native.speed == 0. && native.default_pose
    }

    fn tick_at(
        &self,
        session: &mut SkiingSession,
        delta_sec: f32,
        input: SkiingInput,
        now: Instant,
    ) {
        if session.phase() != SkiingPhase::Running {
            return;
        }
        if session.advance_countdown(delta_sec) {
            self.native.borrow_mut().enter_finish(&self.rider);
            return;
        }
        let snowball = session
            .snowball_pose()
            .map(|pose| (pose.distance, self.snowball_catch.radius));
        let now_ms = self.rider.clock_start.elapsed().as_millis();
        let (outcome, step, halfway_reached, halfway_crossing) = {
            let mut native = self.native.borrow_mut();
            let outcome = native.step(
                self.frame_clock.ticks,
                input,
                &self.track,
                &self.rider,
                &self.obstacle_boxes,
                &self.treasure_boxes,
                snowball,
                now_ms,
                rider_random,
            );
            let step = NativeCourseStep {
                route_distance: native.route_distance,
                track_length: self.track.length(),
                speed: native.speed,
                jump_height: native.jump_height(),
                stumbling: native.state == RiderMoveState::Stumble,
                collected_treasure: outcome.collected_treasure,
                reached_finish: outcome.reached_finish,
                caught_by_snowball: outcome.caught_by_snowball,
            };
            (
                outcome,
                step,
                native.halfway_reached,
                native.halfway_crossing,
            )
        };
        if outcome.reached_finish {
            session.hide_snowball();
        }
        session.apply_native_step(step);
        if session.remaining_sec() > 0. && !outcome.reached_finish {
            session.update_snowball_native(
                now,
                halfway_reached,
                halfway_crossing,
                |crossing| self.track.snowball_seed_at_distance(crossing),
                |ball| self.track.advance_snowball(ball, self.frame_clock.ticks),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skiing_treasure_spin_uses_native_warmup_and_rolling_frame_window() {
        let mut clock = SkiingFrameClock::new();
        let mut yaw = 0.;
        for frame in 1..=61 {
            clock.sample(0.025);
            yaw = advance_treasure_yaw(yaw, clock.ticks);
            assert_eq!(yaw, (frame % 60) as f32 * 6.);
        }
        for (dt, yaw_bits) in [(0.05, 0x4151_d6c2), (0.1, 0x41a4_8ca2), (0., 0x41df_4698)] {
            clock.sample(dt);
            yaw = advance_treasure_yaw(yaw, clock.ticks);
            assert_eq!(yaw, f32::from_bits(yaw_bits));
        }
        clock.sample(0.025);
        assert_eq!(advance_treasure_yaw(357., clock.ticks), 0.);
    }

    #[test]
    fn skiing_frame_clock_keeps_stalls_until_their_ring_slots_are_replaced() {
        let mut clock = SkiingFrameClock::new();
        for _ in 0..61 {
            clock.sample(0.03125);
            assert_eq!(clock.ticks, 1.);
        }
        clock.sample(0.5);
        assert_eq!(clock.ticks.to_bits(), 0x3fe7_e4ea);
        clock.sample(0.75);
        assert_eq!(clock.ticks.to_bits(), 0x4016_94a5);
        for _ in 0..60 {
            clock.sample(0.03125);
            assert_eq!(clock.ticks.to_bits(), 0x4016_94a5);
        }
        clock.sample(0.03125);
        assert_eq!(clock.ticks.to_bits(), 0x3fff_fcb2);
        clock.sample(0.03125);
        assert_eq!(clock.ticks.to_bits(), 0x3fba_b852);
    }

    #[test]
    fn skiing_intro_reveals_text_only_after_the_note_opens() {
        let mut intro = NoteState::Opening(0.);
        assert_eq!(
            intro.panel(INTRO_RECT),
            Some(([384., 308., 416., 340.], false))
        );
        assert!(intro.update(0.25, 250, false));
        assert_eq!(
            intro.panel(INTRO_RECT),
            Some(([285., 284., 515., 364.], false))
        );
        assert!(intro.update(0.25, 500, false));
        assert_eq!(intro.panel(INTRO_RECT), Some((INTRO_RECT, true)));
        assert_eq!(
            hud_corners([1600., 900.], INTRO_RECT),
            [[372., 390.], [1228., 582.]]
        );
    }

    #[test]
    fn skiing_intro_blocks_movement_and_clock_through_the_dismissal_update() {
        use super::super::minigames::SkiingInput;
        let mut intro = NoteState::Opening(0.);
        let mut session = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let input = SkiingInput {
            accel: 1.,
            jump: true,
            ..Default::default()
        };
        for (elapsed_ms, dismiss) in [(0, true), (600, true), (601, true), (7000, false)] {
            if !intro.update(0.25, elapsed_ms, dismiss) {
                session.tick(0.25, input);
            }
            assert!(intro.is_open(), "modal admitted at {elapsed_ms} ms");
            assert_eq!(session.remaining_sec(), 59.);
            assert_eq!(session.player_distance(), 0.);
        }
        assert!(intro.update(0.25, 7001, true));
        assert!(!intro.is_open());
        assert_eq!(hud_digits(session.remaining_sec()), [5, 9]);
        assert_eq!(intro.panel(INTRO_RECT), Some((INTRO_RECT, false)));
        assert!(!intro.update(0.25, 7251, false));
        session.tick(0.25, SkiingInput::default());
        assert_eq!(session.remaining_sec(), 58.75);
        assert!(session.player_distance() > 0.);
        assert!(!intro.update(0.25, 7501, false));
        assert!(intro.panel(INTRO_RECT).is_none());
    }

    #[test]
    fn skiing_result_waits_for_blackout_then_arms_independently() {
        let coast = FinishCoast::new(1., 1000., 27., false);
        let mut result = SkiingResult::new(String::new(), 12., Some(coast));
        let now = Instant::now();
        assert!(!result.update(2.5, now, true, true));
        assert!(result.modal.is_none());
        assert_eq!(result.fade.frame(None, true, false), Some(1.));
        assert!(!result.update(0.001, now, true, true));
        assert_eq!(
            result.modal.as_ref().unwrap().1.panel(RESULT_RECT),
            Some(([384., 300., 416., 332.], false))
        );
        assert!(!result.update(0.6, now + Duration::from_millis(600), true, true));
        assert_eq!(
            result.modal.as_ref().unwrap().1.panel(RESULT_RECT),
            Some(([320., 221., 480., 411.], true))
        );
        assert!(!result.update(0.001, now + Duration::from_millis(601), true, true));
        assert!(result.update(0.001, now + Duration::from_millis(602), true, true));
        assert!(!result.update(0.001, now + Duration::from_millis(603), true, true));
    }

    #[test]
    fn skiing_blackout_waits_for_coast_and_opens_result_only_once() {
        let coast = FinishCoast::new(150., 500., 27., false);
        let mut result = SkiingResult::new(String::new(), 29., Some(coast));
        let now = Instant::now();
        assert!(!result.update(3., now, true, true));
        assert!(result.modal.is_none());
        assert!(result.coast.as_ref().unwrap().speed > 0.);
        assert_eq!(result.fade.frame(None, true, false), Some(1.));

        let opened = now + Duration::from_secs(2);
        assert!(!result.update(2., opened, true, true));
        assert_eq!(result.coast.as_ref().unwrap().speed, 0.);
        assert_eq!(result.modal.as_ref().unwrap().0, opened);
        assert!(!result.update(0.7, opened + Duration::from_millis(700), true, true));
        assert_eq!(result.modal.as_ref().unwrap().0, opened);
        assert!(result.update(0.001, opened + Duration::from_millis(701), true, true));
        assert!(!result.update(1., opened + Duration::from_millis(1701), true, true));
    }

    #[test]
    fn skiing_coast_brakes_before_moving_and_only_timeout_keeps_travelling() {
        let tick = 1. / RETAIL_RIDER_TICKS_PER_SECOND;
        let mut timeout = FinishCoast::new(1., 500., RETAIL_RIDER_TICKS_PER_SECOND, true);
        let mut caught = FinishCoast::new(1., 500., RETAIL_RIDER_TICKS_PER_SECOND, false);
        timeout.step(tick);
        caught.step(tick);
        assert_eq!(timeout.speed, 0.5);
        assert_eq!(timeout.distance, 500. + 0.5 * tick);
        assert_eq!(caught.speed, 0.5);
        assert_eq!(caught.distance, 500.);

        let after_moving = timeout.distance;
        timeout.step(tick);
        assert_eq!(timeout.speed, 0.);
        assert_eq!(timeout.distance, after_moving);
        assert!(!timeout.default_pose, "exact zero does not select c01");
        caught.step(2. * tick);
        assert_eq!(caught.speed, 0.);
        assert_eq!(caught.distance, 500.);
        assert!(caught.default_pose, "negative overshoot selects c01");
    }

    #[test]
    fn skiing_result_lists_collected_names_and_the_supplied_score_without_a_time_line() {
        let labels = ["Skiing ", "won", "Treasure:", "None", "Score:"];
        assert_eq!(
            format_result(labels, 713, ["A", "B"].into_iter()),
            "\n    Skiing won\n\n    Treasure:\n    A\n    B\n\n    Score: 713"
        );
        assert_eq!(
            format_result(labels, 30, std::iter::empty()),
            "\n    Skiing won\n\n    Treasure:\n       None\n    Score: 30"
        );
    }

    #[test]
    fn skiing_result_lists_pickups_for_both_modes_only_on_success() {
        use super::super::minigames::SkiingInput;

        for cover in [false, true] {
            let mut session = SkiingSession::new(
                cover,
                None,
                ["First", "Second", "Third"].map(str::to_owned),
                [false; 3],
            );
            for frame in 0..32 {
                session.tick(
                    0.25,
                    SkiingInput {
                        steer: if frame == 0 { 1. } else { 0. },
                        accel: 1.,
                        jump: false,
                    },
                );
            }
            assert_eq!(result_names(&session, true).collect::<Vec<_>>(), ["First"]);
            assert_eq!(result_names(&session, false).next(), None);
        }
    }

    #[test]
    fn skiing_snowball_steps_toward_one_sample_and_stops_past_the_end() {
        let track = Track {
            points: vec![
                (0., Vec3::new(0., 0., 0.)),
                (2., Vec3::new(2., 0., 0.)),
                (5., Vec3::new(2., 3., 0.)),
                (11., Vec3::new(2., 3., 6.)),
            ],
            authored_positions: vec![],
        };
        let step = |distance, position, travel: f32| {
            track.advance_snowball(
                SkiingSnowballPose { distance, position },
                travel / RETAIL_SNOWBALL_SPEED,
            )
        };
        // These are the observed retail XYZ updates on this nonuniform path.
        for (start, pos, travel, distance, expected) in [
            (2., Vec3::new(2., 0., 0.), 1., 3., [2., 1., 0.]),
            (2.5, Vec3::new(2., 0., 0.), 4., 6.5, [2., 4., 0.]),
            (4.5, Vec3::new(2., 2.5, 0.), 0.5, 5., [2., 3., 0.]),
            (7., Vec3::new(2., 4., 0.), 5., 12., [2., 3.178005, 4.93197]),
            (11., Vec3::new(2., 3., 6.), 1., 12., [2., 4., 6.]),
        ] {
            let ball = step(start, pos, travel).unwrap();
            assert!((ball.distance - distance).abs() < 0.00001);
            assert_camera_point(ball.position, expected);
        }
        assert!(step(11.0_f32.next_up(), Vec3::new(2., 3., 6.), 1.).is_none());

        let start = Vec3::new(16_777_216., 0., 0.);
        let track = Track {
            points: vec![(0., start), (8., Vec3::new(16_777_224., 0., 0.))],
            authored_positions: vec![],
        };
        let ball = track
            .advance_snowball(
                SkiingSnowballPose {
                    distance: 1.,
                    position: start,
                },
                1.5 / RETAIL_SNOWBALL_SPEED,
            )
            .unwrap();
        assert_eq!(ball.position.x, 16_777_218.);
        assert_eq!(ball.distance, 3.);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_result_resolves_distinct_outcomes_and_common_labels() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let language = skiing_language(&vfs).unwrap();
        let win = result_labels(&language, true).unwrap();
        let loss = result_labels(&language, false).unwrap();
        assert_ne!(win[1], loss[1]);
        assert_eq!(win[0], loss[0]);
        assert_eq!(win[2..], loss[2..]);
        assert!(format_result(loss, 0, std::iter::empty()).contains(loss[3]));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_intro_resolves_all_four_lines_and_nine_note_slices() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let text = intro_text(&vfs).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        for (line, keyword) in lines.into_iter().zip(["跳跃", "宝物", "雪球", "终点"]) {
            assert!(line.contains(keyword), "{line}");
        }
        for name in NOTE {
            let image = read_image(&vfs, name).unwrap();
            assert_eq!(image.dimensions(), (32, 32), "{name}");
            assert!(image.pixels().any(|pixel| pixel[3] > 0), "{name}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_pickup_gives_one_cue_and_localized_notice_per_new_collection() {
        use super::super::minigames::SkiingInput;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        );
        let stats = assets.stats_data();
        let names = SKIING_TREASURE_IDS.map(|id| stats.item(id).unwrap().name.clone());
        let wav = assets.load_snd_data("wa006").unwrap();
        assert_eq!((&wav[..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        for cover in [false, true] {
            let mut session = SkiingSession::new(cover, None, names.clone(), [false, true, false]);
            let mut feedback = Vec::new();
            for frame in 0..70 {
                let before = collected_treasures(&session);
                session.tick(
                    0.25,
                    SkiingInput {
                        steer: match frame {
                            0 => 1.,
                            32 | 33 => -1.,
                            _ => 0.,
                        },
                        accel: 1.,
                        jump: false,
                    },
                );
                let (notices, cues) = pickup_feedback(&assets, &session, before);
                let cues: Vec<_> = cues.collect();
                if !notices.is_empty() || !cues.is_empty() {
                    feedback.push((notices, cues));
                }
            }
            let mut expected = vec![(vec![format!("得到{}", names[0])], vec!["wa006"])];
            if cover {
                expected.push((vec![format!("得到{}", names[1])], vec!["wa006"]));
            }
            assert_eq!(feedback, expected);
            assert_eq!(collected_treasures(&session), [true, cover, false]);
            assert!(session.player_distance() > session.treasures()[1].distance);
        }
    }

    #[test]
    fn skiing_hud_shows_two_digits_and_keeps_the_exact_second_boundary() {
        assert_eq!(hud_digits(59.), [5, 9]);
        assert_eq!(hud_digits(58.), [5, 9]);
        assert_eq!(hud_digits(57.999), [5, 8]);
        assert_eq!(hud_digits(8.5), [0, 9]);
        assert_eq!(hud_digits(0.), [0, 0]);
    }

    #[test]
    fn skiing_hud_rectangles_scale_with_the_full_viewport() {
        let display = [1600., 900.];
        assert_eq!(
            hud_corners(display, HUD_TIMER),
            [[1362., 0.], [1600., 138.]]
        );
        assert_eq!(
            HUD_DIGITS.map(|rect| hud_corners(display, rect)),
            [[[1458., 24.], [1522., 60.]], [[1506., 24.], [1570., 60.]]],
        );
        assert_eq!(
            hud_corners(display, HUD_WARNING),
            [[1288., 300.], [1400., 396.]]
        );
    }

    #[test]
    fn skiing_hud_warning_starts_at_halfway_and_switches_strictly_after_160_ms() {
        let mut warning = SnowballWarning::default();
        let ms = Duration::from_millis;
        assert_eq!(warning.update(0.499, ms(1000)), None);
        assert_eq!(warning.update(0.5, ms(2000)), Some(0));
        assert_eq!(warning.update(0.5, ms(2160)), Some(0));
        assert_eq!(warning.update(0.6, ms(2161)), Some(1));
        assert_eq!(warning.update(0.7, ms(2500)), Some(1));
        assert_eq!(warning.update(0.8, ms(2661)), Some(0));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_hud_panel_digits_and_warning_decode() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let mut paths = Vec::from(HUD_WARNING_PATHS.map(str::to_owned));
        paths.push(HUD_TIMER_PATH.to_owned());
        paths.extend((0..10).map(|digit| format!("Appraise/Number/{digit}.tga")));
        for path in paths {
            let image = read_image(&vfs, &format!("SubGame/{path}"))
                .unwrap_or_else(|error| panic!("{path}: {error:#}"));
            assert!(image.pixels().any(|pixel| pixel[3] > 0), "{path}");
        }
    }

    fn assert_camera_point(actual: Vec3, expected: [f32; 3]) {
        assert!(
            [actual.x, actual.y, actual.z]
                .into_iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 0.003),
            "{actual:?} != {expected:?}",
        );
    }

    #[test]
    fn skiing_camera_matches_retail_rider_handoff_on_both_turn_sides() {
        let ground = Vec3::new(-10220.8, 1303.8, 253.1);
        let mut camera = Camera::new();
        for (movement, eye, up) in [
            (
                [18.1, 0., 0.1],
                [-10656.964, 2150.4492, 250.69025],
                [0.82902, 0.55919, 0.00458],
            ),
            (
                [31., -9., 41.],
                [-10490.615, 2150.4492, -89.60167],
                [0.51284, 0.55919, 0.65138],
            ),
            (
                [-7., 12., 30.],
                [-10037.516, 2150.4492, -142.69234],
                [-0.34837, 0.55919, 0.75229],
            ),
        ] {
            let pose = ChasePose::new(ground, movement.into());
            pose.apply(&mut camera);
            assert_camera_point(pose.target, [-10220.8, 1503.8, 253.1]);
            assert_camera_point(camera.transform().position(), eye);
            let basis = camera.transform().matrix();
            assert_camera_point(Vec3::new(basis[0][1], basis[1][1], basis[2][1]), up);
        }
    }

    #[test]
    fn skiing_camera_halfway_orbit_holds_and_returns_one_degree_per_update() {
        let mut orbit = HalfwayOrbit::Waiting;
        orbit.observe_progress(0.499);
        assert_eq!(orbit.publish_offset(0), 0);
        orbit.observe_progress(0.5);
        for degrees in 1..=80 {
            // Deliberately use the same time for every update: the ramp is not time-based.
            assert_eq!(orbit.publish_offset(10_000), degrees);
        }
        assert_eq!(orbit.publish_offset(12_600), 80);
        assert_eq!(orbit.publish_offset(12_601), 80);
        for degrees in (0..80).rev() {
            assert_eq!(orbit.publish_offset(12_602), degrees);
        }
        orbit.observe_progress(0.4);
        orbit.observe_progress(0.6);
        assert_eq!(orbit.publish_offset(14_000), 0);
    }

    #[test]
    fn skiing_camera_halfway_orbit_applies_to_the_previous_chase_pose() {
        let track =
            Track::parse("*MESH_NUMVERTEX 2\n*MESH_VERTEX 0 0 0 0\n*MESH_VERTEX 1 10 0 0").unwrap();
        let session = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let mut camera = ChaseCamera::new(&track, &session);
        let halfway = Vec3::new(2., 0., 0.);
        camera.advance_at(Vec3::new(1., 0., 0.), 0.499, 0);
        let crossing = camera.advance_at(halfway, 0.5, 1);
        assert_camera_point(crossing.eye, [-435.17045, 846.649, 0.]);
        let after_bend = Vec3::new(2., 0., 1.);
        let first = camera.advance_at(after_bend, 0.501, 2);
        assert_camera_point(first.target, [2., 200., 0.]);
        assert_camera_point(first.eye, [-434.104, 846.649, -7.612]);
        let second = camera.advance_at(after_bend, 0.501, 3);
        assert_camera_point(second.target, [2., 200., 1.]);
        assert_camera_point(second.eye, [17.222, 846.649, -434.905]);
    }

    #[test]
    fn skiing_track_uses_native_axes_and_interpolates_by_distance() {
        let track = Track::parse(
            "\
                *MESH_NUMVERTEX 4\n\
                *MESH_VERTEX 0 0 -12 7\n\
                *MESH_VERTEX 1 1 -12 7\n\
                *MESH_VERTEX 2 1 -12 7\n\
                *MESH_VERTEX 3 10 -12 7\n",
        )
        .unwrap();
        let sample = track.sample(0.5);
        assert_eq!((sample.x, sample.y, sample.z), (5., 7., 12.));
        let (left, facing) = track.placement(0.5, -1., 3.);
        assert!(left.z > sample.z && facing.x > left.x);
        assert_eq!(left.y, 10.);
        assert!(Track::parse("*MESH_NUMVERTEX 2\n*MESH_VERTEX 0 0 0 0").is_err());
        assert!(Track::parse("*MESH_NUMVERTEX 2\n*MESH_VERTEX 1 1 2 3").is_err());
    }

    #[test]
    fn skiing_jump_pose_recovery_waits_for_touchdown_and_clip_completion() {
        use RiderPose::*;
        let next =
            |pose: RiderPose, airborne, finished| pose.next(airborne, false, finished, || Glide);
        assert_eq!(next(Glide, true, false), Jump);
        assert_eq!(next(Jump, true, true), Jump);
        assert_eq!(next(Jump, false, false), Jump);
        assert_eq!(next(Jump, false, true), Recover);
        assert_eq!(next(Recover, false, false), Recover);
        assert_eq!(next(Recover, false, true), Glide);
        assert_eq!(next(Recover, true, false), Jump);
    }

    #[test]
    fn skiing_idle_variation_rolls_only_after_the_strict_interval() {
        use RiderPose::*;
        for (roll, expected) in [
            (99, Glide),
            (100, IdleVariation),
            (199, IdleVariation),
            (200, Recover),
            (299, Recover),
        ] {
            let mut timer = super::IdleVariation::new(50);
            assert_eq!(timer.on_clip_end(500, || panic!("too early")), Glide);
            assert_eq!(
                timer.on_clip_end(550, || panic!("threshold is strict")),
                Glide
            );
            let mut draws = [2599, roll].into_iter();
            assert_eq!(timer.on_clip_end(551, || draws.next().unwrap()), expected);
            assert_eq!(draws.next(), None);
            assert_eq!(
                timer.on_clip_end(900, || panic!("timer re-arms on clip end")),
                Glide
            );
            assert_eq!(
                timer.on_clip_end(4499, || panic!("threshold is strict")),
                Glide
            );
            assert_eq!(timer.on_clip_end(4500, || 100), IdleVariation);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_rider_plays_variations_and_stumble_transitions() {
        use super::super::minigames::SkiingInput;
        use RiderPose::*;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        );
        for action in ["h01", "h02", "h03", "h04", "h06"] {
            let path = assets.mv3_path("101", action);
            let clip =
                fileformats::mv3::read_mv3(&mut BufReader::new(assets.vfs().open(path).unwrap()))
                    .unwrap();
            assert!(clip.action_desc.is_empty(), "{action}");
        }

        let rider = Rider::load(&assets).unwrap();
        let scene = CoreScene::create();
        scene.add_entity(rider.entity.clone());
        scene.load();
        let step_clip = |pose| {
            let clip = rider.clip(pose).inner::<AnimatedMeshComponent>();
            scene.update(clip.morph_animation_length().unwrap() + 0.01);
            scene.update(0.01);
        };
        rider.idle_timer.set(super::IdleVariation::new(0));
        let glide_id = rider.glide.inner::<AnimatedMeshComponent>().playback_id();
        rider.update_at(false, false, 100, || panic!("no clip boundary yet"));
        step_clip(Glide);
        rider.update_at(false, false, 500, || {
            panic!("first clip end arms the timer")
        });
        assert_eq!(
            rider.glide.inner::<AnimatedMeshComponent>().playback_id(),
            glide_id
        );
        step_clip(Glide);
        rider.update_at(false, false, 1000, || 100);
        assert_eq!(rider.pose.get(), IdleVariation);
        step_clip(IdleVariation);
        rider.update_at(false, false, 1650, || {
            panic!("variation completion re-arms the timer")
        });
        assert_eq!(rider.pose.get(), Glide);

        let mut session = SkiingSession::new(false, None, Default::default(), [false; 3]);
        session.tick(
            0.2,
            SkiingInput {
                steer: -1.,
                ..Default::default()
            },
        );
        for _ in 0..40 {
            session.tick(0.25, SkiingInput::default());
            if session.is_stumbling() {
                break;
            }
        }
        assert!(session.obstacles()[0].hit && session.is_stumbling());
        rider.update_at(false, session.is_stumbling(), 2000, || {
            panic!("impact takes priority")
        });
        assert_eq!(rider.pose.get(), Stumble);
        let stumble_id = rider.stumble.inner::<AnimatedMeshComponent>().playback_id();
        for frame in 1..=5 {
            session.tick(0.25, SkiingInput::default());
            scene.update(0.25);
            rider.update_at(false, session.is_stumbling(), 2000 + frame * 250, || {
                panic!("no idle roll during stumble")
            });
        }
        assert!(!session.is_stumbling());
        assert_eq!(rider.pose.get(), Resume);
        assert_eq!(
            rider.stumble.inner::<AnimatedMeshComponent>().playback_id(),
            stumble_id
        );
        rider.update_at(false, false, 3251, || panic!("resume is still playing"));
        assert_eq!(rider.pose.get(), Resume);
        step_clip(Resume);
        rider.update_at(false, false, 4500, || {
            panic!("resume returns directly to glide")
        });
        assert_eq!(rider.pose.get(), Glide);

        step_clip(Glide);
        rider.update_at(false, false, 5000, || 200);
        assert_eq!(rider.pose.get(), Recover);
        rider.update_at(false, false, 5001, || {
            panic!("h04 has not reached its loop boundary")
        });
        assert_eq!(rider.pose.get(), Recover);
        step_clip(Recover);
        rider.update_at(false, false, 9000, || {
            panic!("h04 completion re-arms the timer")
        });
        assert_eq!(rider.pose.get(), Glide);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_track_fits_terrain_and_has_course_models() {
        use radiance::scene::DefaultSceneManager;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let track = Track::load(&vfs).unwrap();
        let packed = vfs.read_to_end(PACKED_TRACK).unwrap();
        let packed = Track::parse(std::str::from_utf8(&packed).unwrap()).unwrap();
        assert_eq!(track.points.len(), 4950);
        for (a, b) in track.points.iter().zip(&packed.points) {
            assert_eq!(a.0, b.0);
            assert_eq!((a.1.x, a.1.y, a.1.z), (b.1.x, b.1.y, b.1.z));
        }
        let read_model = |name: &str| {
            let path = format!("/basedata/basedata/{name}");
            fileformats::pol::read_pol(&mut BufReader::new(vfs.open(&path).unwrap())).unwrap()
        };
        let terrain = read_model(TERRAIN);
        assert_eq!(read_model(&format!("{ROOT}/Ball/Ball.POL")).meshes.len(), 1);
        // All sampled points must be near some local terrain mesh, not merely
        // inside the AABB of the whole level.
        for (_, point) in track.points.iter().step_by(250) {
            assert!(
                terrain.meshes.iter().any(|mesh| {
                    (mesh.aabb_min.x - 100. ..=mesh.aabb_max.x + 100.).contains(&point.x)
                        && (mesh.aabb_min.y - 100. ..=mesh.aabb_max.y + 100.).contains(&point.y)
                        && (mesh.aabb_min.z - 100. ..=mesh.aabb_max.z + 100.).contains(&point.z)
                }),
                "track not near the terrain at {point:?}"
            );
        }
        for name in [
            "SubGame/Skee/Weapon/J13.POL",
            "SubGame/Skee/SkeeScene/Ball/Ball.POL",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain((0..6).map(|i| format!("{ROOT}/Obstruct/obstruct{i}.POL")))
        .chain((0..3).map(|i| format!("{ROOT}/Treasure/Treasure{i}.POL")))
        {
            let model = read_model(&name);
            if name.contains("/Obstruct/") {
                assert_eq!(model.meshes.len(), 1, "{name}");
            }
            assert!(
                model.meshes.iter().any(|mesh| !mesh.vertices.is_empty()),
                "{name}"
            );
        }

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            crate::GameType::PAL3,
        ));
        let rider_definition = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/ROLE/101/101.ini")
            .unwrap();
        assert!(rider_definition.starts_with(";#MV3#"));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        scenes.push_scene(field.clone());
        let mut session = SkiingSession::new(false, Some(99), Default::default(), [false; 3]);
        let mut course =
            SkiingCourse::enter_with_treasure_seed(&assets, &scenes, &session, || Ok(1)).unwrap();
        assert!(course.owns_current_scene(&scenes));
        assert_skiing_obstacle_contact(&mut course);
        assert_skiing_treasure_contact(&assets, &mut course);
        use super::super::minigames::SkiingInput;
        let old_eye = {
            let camera = course.scene.camera();
            assert_eq!(camera.near_clip(), 50.);
            assert_eq!(camera.far_clip(), 6000.);
            assert!((camera.projection_matrix()[0][0] - 4.331_476).abs() < 0.001);
            camera.transform().position()
        };
        assert_camera_point(old_eye, [-10656.964, 2150.4492, 250.69025]);
        course.tick(&mut session, 0.25, SkiingInput::default());
        course.update(&session);
        assert_eq!(
            Vec3::sub(&course.scene.camera().transform().position(), &old_eye).norm(),
            0.,
        );
        let first_pose = course.chase.borrow().next_pose;
        assert!(Vec3::sub(&first_pose.eye, &old_eye).norm() > 5.);

        let glide = course.rider.glide.inner::<AnimatedMeshComponent>();
        let jump = course.rider.jump.inner::<AnimatedMeshComponent>();
        let recovery = course.rider.recovery.inner::<AnimatedMeshComponent>();
        let initial_glide = glide.playback_id();
        assert_eq!(course.rider.pose.get(), RiderPose::Glide);
        course.tick(
            &mut session,
            0.05,
            SkiingInput {
                jump: true,
                ..Default::default()
            },
        );
        // Step one more frame so jump ascent lifts jump_y above ground_pos.y.
        course.tick(&mut session, 0.05, SkiingInput::default());
        course.update(&session);
        let camera_eye = course.scene.camera().transform().position();
        assert_eq!(Vec3::sub(&camera_eye, &first_pose.eye).norm(), 0.);
        let jump_pose = course.chase.borrow().next_pose;
        let ground_height = course.native.borrow().ground_pos.y;
        assert!(session.jump_height() > 0.);
        assert_eq!(jump_pose.target.y, ground_height + 200.);
        course.update(&session);
        assert_eq!(
            Vec3::sub(&course.chase.borrow().next_pose.eye, &jump_pose.eye).norm(),
            0.,
        );
        assert_eq!(course.rider.pose.get(), RiderPose::Jump);
        let jump_playback = jump.playback_id();
        let frame_time = 1. / 60.;
        let clip_time =
            jump.morph_animation_length().unwrap() + recovery.morph_animation_length().unwrap();
        assert!(clip_time.is_finite() && clip_time > 0.);
        let frames = ((clip_time + 4.) / frame_time).ceil() as usize;
        for _ in 0..frames {
            course.tick(&mut session, frame_time, SkiingInput::default());
            course.update(&session);
            if course.rider.pose.get() == RiderPose::Recover {
                break;
            }
            course.scene.update(frame_time);
        }
        assert!(recovery.playback_id() > 0);
        assert_eq!(course.rider.pose.get(), RiderPose::Recover);
        assert_eq!(jump.playback_id(), jump_playback);
        assert_eq!(glide.playback_id(), initial_glide);

        // Verify finish-coast handoff (stopping in place when ended).
        let distance = session.player_distance();
        let mut coast = FinishCoast::new(
            session.player_speed(),
            distance,
            course.track.length() / SKIING_COURSE_LENGTH,
            false,
        );
        course.update_with_finish(&session, Some(&coast));
        let caught_position = course.skier.transform().borrow().position();
        assert_eq!(course.rider.pose.get(), RiderPose::Glide);
        assert_eq!(glide.playback_id(), initial_glide + 1);
        coast.step(2.5);
        course.update_with_finish(&session, Some(&coast));
        assert_eq!(course.rider.pose.get(), RiderPose::Stopped);
        assert_eq!(
            Vec3::sub(
                &course.skier.transform().borrow().position(),
                &caught_position
            )
            .norm(),
            0.
        );
        assert_eq!(session.player_distance(), distance);

        course.leave(&scenes);
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_snowball_launches_once_from_the_halfway_sample() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes =
            ComRc::<ISceneManager>::from_object(radiance::scene::DefaultSceneManager::new());
        let mut session = SkiingSession::new(false, None, Default::default(), [false; 3]);
        let mut course = SkiingCourse::enter(&assets, &scenes, &session).unwrap();
        assert!((course.snowball_catch.radius - 113.556_146_812_116_76).abs() < 1e-10);
        assert!(!course.snowball.visible());

        let mut now = Instant::now();
        while session.phase() == SkiingPhase::Running && !course.native.borrow().halfway_reached {
            course.sample_frame(0.125);
            course.tick_at(&mut session, 0.01, SkiingInput::default(), now);
            assert!(session.snowball_pose().is_none());
            now += Duration::from_millis(125);
        }
        assert_eq!(session.phase(), SkiingPhase::Running);
        let crossing = course.native.borrow().halfway_crossing;
        let (at, position) = course.track.sample_at_or_after(crossing).unwrap();
        assert_eq!(course.track.snowball_seed_at_distance(at).distance, at);

        // Even a long stall after crossing does not count before the next update arms the timer.
        let armed_at = now + Duration::from_secs(1);
        let input = SkiingInput::default();
        course.sample_frame(0.125);
        course.tick_at(&mut session, 0.01, input, armed_at);
        course.sample_frame(0.125);
        course.tick_at(
            &mut session,
            0.01,
            input,
            armed_at + Duration::from_millis(300),
        );
        course.update(&session);
        assert!(!course.snowball.visible());
        assert!(session.snowball_pose().is_none());

        now = armed_at + Duration::from_millis(301);
        // A zero incoming delta still moves both rider and ball on launch via
        // the shared 62-frame rolling tick clock (`0x52f538`..`0x52f55a`).
        let rider_distance = course.native.borrow().route_distance;
        course.sample_frame(0.);
        course.tick_at(&mut session, 0., input, now);
        assert!(course.native.borrow().route_distance > rider_distance);
        let ticks = (61. * 0.125 / 62. * f64::from(RETAIL_RIDER_TICKS_PER_SECOND)) as f32;
        let travel = RETAIL_SNOWBALL_SPEED * ticks;
        let advanced = session.snowball_pose().unwrap();
        assert!((advanced.distance - (at + travel)).abs() < 0.002);
        assert_camera_point(
            advanced.position,
            [position.x, position.y + travel, position.z],
        );
        course.update(&session);
        assert!(course.snowball.visible());
        assert_camera_point(
            course.snowball.transform().borrow().position(),
            [position.x, position.y + travel + 66., position.z],
        );

        now += Duration::from_secs(1);
        course.sample_frame(0.125);
        course.tick_at(&mut session, 0.01, input, now);
        assert!(session.snowball_pose().unwrap().distance > advanced.distance);

        // Induce one native stumble by placing obstacle 0 at the rider's current box
        // center so the rider brakes down to 0 and the snowball closes the gap naturally.
        let frame = 1. / 120.;
        let mut tripped = false;
        loop {
            if !tripped && course.native.borrow().state == RiderMoveState::Glide {
                let rider_center = course
                    .rider
                    .collision_box(course.rider.pose.get())
                    .translated(course.native.borrow().ground_pos)
                    .center;
                course.obstacle_boxes[0].center = rider_center;
            }
            let previous_ball = session.snowball_pose().unwrap().distance;
            now += Duration::from_secs_f32(frame);
            course.sample_frame(frame);
            course.tick_at(&mut session, frame, input, now);
            if course.native.borrow().state == RiderMoveState::Stumble {
                tripped = true;
            }
            let gap =
                (f64::from(course.native.borrow().route_distance) - f64::from(previous_ball)).abs();
            if session.phase() != SkiingPhase::Running {
                assert_eq!(
                    session.phase(),
                    SkiingPhase::Finished {
                        won: false,
                        score: 0
                    }
                );
                assert!(session.remaining_sec() > 0.);
                assert!(gap < course.snowball_catch.radius);
                break;
            }
            assert!(gap >= course.snowball_catch.radius);
        }
        let caught_at = session.player_distance();
        let remaining = session.remaining_sec();
        course.tick(&mut session, frame, input);
        assert_eq!(
            (session.player_distance(), session.remaining_sec()),
            (caught_at, remaining)
        );
    }

    fn assert_skiing_obstacle_contact(course: &mut SkiingCourse) {
        let glide = course.rider.collision_box(RiderPose::Glide);
        let jump = course.rider.collision_box(RiderPose::Jump);
        let obstacle = course.obstacle_boxes[0];
        let rider = glide.translated(Vec3::scalar_mul(-1., &glide.center));
        let obstacle_at = |center| SkiingBox { center, ..obstacle };
        // The shipped h02 and obstacle 0 give exactly representable X and Z limits.
        // The Y sum lies halfway between two f32s, with the rounded value outside.
        for (limit, axis, equality_hits) in [
            (87.463_8_f32, Vec3::new(1., 0., 0.), true),
            (48.816_628_f32, Vec3::new(0., 1., 0.), false),
            (52.551_617_f32, Vec3::new(0., 0., 1.), true),
        ] {
            for (offset, hit) in [
                (limit.next_down(), true),
                (limit, equality_hits),
                (limit.next_up(), false),
            ] {
                let center = Vec3::scalar_mul(offset, &axis);
                assert_eq!(rider.intersects(obstacle_at(center)), hit, "{center:?}");
            }
        }

        let (start, _) = course.track.placement(0., 0., 0.);
        let rider = glide.translated(start);
        let midpoint = rider.center;
        // Move only the first collider next to the start and freeze ticks at 0
        // to exercise the exact native collision boundary at the start point.
        course.frame_clock.ticks = 0.;
        for (dz, hit) in [(52.54, true), (52.56, false)] {
            *course.native.borrow_mut() = NativeRider::new(&course.track, glide.size.y);
            course.rider.play(RiderPose::Glide);
            course.obstacle_boxes[0] =
                obstacle_at(Vec3::new(midpoint.x, midpoint.y, midpoint.z + dz));
            let mut session = SkiingSession::new(true, None, Default::default(), [false; 3]);
            course.tick(&mut session, 0., SkiingInput::default());
            assert_eq!(session.is_stumbling(), hit);
            if hit {
                assert_eq!(course.native.borrow().state, RiderMoveState::Stumble);
                assert_eq!(course.rider.pose.get(), RiderPose::Stumble);
            }
        }
        course.obstacle_boxes[0] = obstacle;
        *course.native.borrow_mut() = NativeRider::new(&course.track, glide.size.y);
        course.rider.play(RiderPose::Glide);
        course.frame_clock.ticks = 1.;
        assert!(rider.intersects(obstacle_at(midpoint)));
        assert!(jump.translated(start).intersects(obstacle_at(midpoint)));
        assert!(
            !jump
                .translated(Vec3::new(start.x, start.y + 55., start.z))
                .intersects(obstacle_at(midpoint))
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_prop_placement_matches_story_and_cover_rules() {
        use radiance::scene::DefaultSceneManager;

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let story = SkiingSession::new(false, None, Default::default(), [false, true, false]);
        let seed_calls = Cell::new(0);
        let seed = || {
            seed_calls.set(seed_calls.get() + 1);
            Ok(seed_calls.get())
        };
        let mut course =
            SkiingCourse::enter_with_treasure_seed(&assets, &scenes, &story, seed).unwrap();
        assert_eq!(seed_calls.get(), 1);
        assert_skiing_obstacle_placement(&course);
        let oracle = [
            [-8614.5, 1414.6, 151.8],
            [1284.7, 751.1, 58.7],
            [-1460.5, 927.1, -361.7],
        ];
        let glide = fileformats::mv3::read_mv3(&mut BufReader::new(
            assets.vfs().open(assets.mv3_path("101", "h02")).unwrap(),
        ))
        .unwrap();
        let [model] = glide.models.as_slice() else {
            panic!("expected a single authored h02 model");
        };
        let height = (model.aabb_max[1] - model.aabb_min[1]) as i32;
        let positions = course.track.treasure_positions(false, 123.875, 1);
        for (index, ([x, y, z], expected_visible)) in
            oracle.into_iter().zip([true, false, true]).enumerate()
        {
            assert_camera_point(positions[index].unwrap(), [x, y, z]);
            assert_camera_point(
                course.treasures[index].transform().borrow().position(),
                [x, y - 164. + (height + height / 3) as f32, z],
            );
            assert!(course.treasure_boxes[index].is_some());
            assert_eq!(course.treasures[index].visible(), expected_visible);
        }
        let before: [_; 3] = std::array::from_fn(|i| {
            let position = course.treasures[i].transform().borrow().position();
            (position, course.treasure_boxes[i].unwrap())
        });
        for _ in 0..15 {
            course.sample_frame(0.025);
            course.advance_treasure_spin();
        }
        for _ in 0..2 {
            course.update(&story);
            for (index, (position, bounds)) in before.iter().enumerate() {
                let transform = course.treasures[index].transform();
                let transform = transform.borrow();
                assert_camera_point(transform.position(), [position.x, position.y, position.z]);
                let matrix = transform.matrix();
                let east = Vec3::new(matrix[0][0], matrix[1][0], matrix[2][0]);
                let up = Vec3::new(matrix[0][1], matrix[1][1], matrix[2][1]);
                let expected_east = if index == 1 {
                    [1., 0., 0.]
                } else {
                    [0., 0., -1.]
                };
                assert_camera_point(east, expected_east);
                assert_camera_point(up, [0., 1., 0.]);
                let updated = course.treasure_boxes[index].unwrap();
                assert_camera_point(
                    updated.center,
                    [bounds.center.x, bounds.center.y, bounds.center.z],
                );
                assert_camera_point(updated.size, [bounds.size.x, bounds.size.y, bounds.size.z]);
            }
        }
        let outside = course.track.treasure_positions(false, 123.875, 1474);
        assert!(outside[0].is_none());
        for (position, index) in outside[1..].iter().zip([4226, 2705]) {
            let point = course.track.authored_positions[index];
            assert_camera_point(position.unwrap(), [point.x, point.y + 164., point.z]);
        }
        course.leave(&scenes);

        let course =
            SkiingCourse::enter_with_treasure_seed(&assets, &scenes, &story, seed).unwrap();
        assert_eq!(seed_calls.get(), 2);
        for (treasure, sample) in course.treasures.iter().zip([145, 4566, 4498]) {
            let point = course.track.authored_positions[sample];
            assert_camera_point(
                treasure.transform().borrow().position(),
                [point.x, point.y + (height + height / 3) as f32, point.z],
            );
        }
        course.leave(&scenes);

        let mut cover = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let course =
            SkiingCourse::enter_with_treasure_seed(&assets, &scenes, &cover, seed).unwrap();
        assert_eq!(seed_calls.get(), 2);
        assert_skiing_obstacle_placement(&course);
        assert!(course.treasure_boxes.iter().all(Option::is_none));
        assert!(course.treasures.iter().all(|entity| !entity.visible()));
        course.tick(&mut cover, 0.25, SkiingInput::default());
        assert_eq!(collected_treasures(&cover), [false; 3]);
    }

    fn assert_skiing_obstacle_placement(course: &SkiingCourse) {
        let oracle = [
            [-3942., 717.4, -77.8],
            [-1699.3, 784.2, -374.6],
            [-1746.5, 622., 426.7],
            [-1110.7, 517.8, -234.4],
            [-2039.5, 281.9, -432.1],
            [1155.8, 574.3, 99.8],
        ];
        assert_eq!(course.obstacles.len(), oracle.len());
        for ((model, bounds), position) in course
            .obstacles
            .iter()
            .zip(&course.obstacle_boxes)
            .zip(oracle)
        {
            assert!(model.visible());
            let transform = model.transform();
            let transform = transform.borrow();
            assert_camera_point(transform.position(), position);
            let matrix = transform.matrix();
            for row in 0..3 {
                for col in 0..3 {
                    assert_eq!(matrix[row][col], if row == col { 1. } else { 0. });
                }
            }
            let mesh = model.get_component(IStaticMeshComponent::uuid()).unwrap();
            let (min, max) = mesh.inner::<StaticMeshComponent>().model_bounds().unwrap();
            let [x, y, z] = position;
            assert_camera_point(
                bounds.center,
                [
                    x + (min.x + max.x) * 0.5,
                    y + (min.y + max.y) * 0.5,
                    z + (min.z + max.z) * 0.5,
                ],
            );
        }
    }

    fn assert_skiing_treasure_contact(assets: &AssetManager, course: &mut SkiingCourse) {
        let glide = course.rider.collision_box(RiderPose::Glide);
        let rider = glide.translated(Vec3::scalar_mul(-1., &glide.center));
        let treasure = course.treasure_boxes[0].unwrap();
        // D19's Z face has an exactly representable boundary with h02.
        let limit = 34.129_604_f32;
        for (z, hit) in [
            (limit.next_down(), true),
            (limit, true),
            (limit.next_up(), false),
        ] {
            assert_eq!(
                rider.intersects(SkiingBox {
                    center: Vec3::new(0., 0., z),
                    ..treasure
                }),
                hit
            );
        }

        let stats = assets.stats_data();
        let names = SKIING_TREASURE_IDS.map(|id| stats.item(id).unwrap().name.clone());
        let (start, _) = course.track.placement(0., 0., 0.);
        let center = glide.translated(start).center;
        let mut session = SkiingSession::new(false, None, names.clone(), [false; 3]);
        let initial = collected_treasures(&session);
        // Probe at a fixed track position instead of depending on frame cadence.
        course.frame_clock.ticks = 0.;
        *course.native.borrow_mut() = NativeRider::new(&course.track, glide.size.y);
        course.rider.play(RiderPose::Glide);
        course.treasure_boxes[0].as_mut().unwrap().center =
            Vec3::new(center.x, center.y, center.z + 34.14);
        course.tick(&mut session, 0., SkiingInput::default());
        assert_eq!(collected_treasures(&session), initial);
        course.treasure_boxes[0].as_mut().unwrap().center.z = center.z + 34.12;
        course.tick(&mut session, 0., SkiingInput::default());
        assert_eq!(collected_treasures(&session), [true, false, false]);
        let (notices, cues) = pickup_feedback(assets, &session, initial);
        assert_eq!(notices, [format!("得到{}", names[0])]);
        assert_eq!(cues.collect::<Vec<_>>(), ["wa006"]);
        let collected = collected_treasures(&session);
        course.tick(&mut session, 0., SkiingInput::default());
        let (notices, mut cues) = pickup_feedback(assets, &session, collected);
        assert!(notices.is_empty());
        assert_eq!(cues.next(), None);

        let other_treasure = course.treasure_boxes[1];
        course.treasure_boxes[1].as_mut().unwrap().center = center;
        let mut owned = SkiingSession::new(false, None, names.clone(), [true, false, false]);
        course.tick(&mut owned, 0., SkiingInput::default());
        assert_eq!(collected_treasures(&owned), [false; 3]);
        course.treasure_boxes[1] = other_treasure;

        // A new stumble does not suppress this frame's pickup. It does suppress
        // the next frame, even when the next prize overlaps the rider.
        let obstacle = course.obstacle_boxes[0];
        course.obstacle_boxes[0].center = center;
        let mut hit = SkiingSession::new(false, None, names, [false; 3]);
        course.tick(&mut hit, 0., SkiingInput::default());
        assert!(hit.is_stumbling());
        assert_eq!(collected_treasures(&hit), [true, false, false]);
        course.treasure_boxes[0] = Some(treasure);
        course.treasure_boxes[1].as_mut().unwrap().center = center;
        course.tick(&mut hit, 0., SkiingInput::default());
        assert_eq!(collected_treasures(&hit), [true, false, false]);
        course.treasure_boxes[1] = other_treasure;
        course.obstacle_boxes[0] = obstacle;
        *course.native.borrow_mut() = NativeRider::new(&course.track, glide.size.y);
        course.rider.play(RiderPose::Glide);
        course.frame_clock.ticks = 1.;
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_native_rider_jump_ascent_descent_and_recovery_handoff() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes =
            ComRc::<ISceneManager>::from_object(radiance::scene::DefaultSceneManager::new());
        let mut session = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let course = SkiingCourse::enter(&assets, &scenes, &session).unwrap();
        let glide_height = course.rider.collision_box(RiderPose::Glide).size.y;
        let expected_apex = (f64::from(glide_height) * f64::from(1.0_f32 / 3.0_f32)
            + f64::from(glide_height)) as f32;
        assert_eq!(course.native.borrow().max_jump_offset, expected_apex);

        course.tick(
            &mut session,
            0.016,
            SkiingInput {
                jump: true,
                ..Default::default()
            },
        );
        assert_eq!(course.native.borrow().state, RiderMoveState::Jump);
        assert_eq!(course.rider.pose.get(), RiderPose::Jump);

        let mut reached_apex = false;
        let mut saw_gravity = false;
        for _ in 0..120 {
            course.tick(&mut session, 0.016, SkiingInput::default());
            course.scene.update(0.016);
            let native = course.native.borrow();
            if native.state == RiderMoveState::Jump && !native.jump_ascending {
                reached_apex = true;
                if native.jump_speed > RETAIL_RIDER_JUMP_SPEED {
                    saw_gravity = true;
                }
            }
            if native.state == RiderMoveState::Glide && native.prior_state == RiderMoveState::Jump {
                break;
            }
        }
        assert!(
            reached_apex,
            "jump should reach max_jump_offset and descend"
        );
        assert!(
            saw_gravity,
            "descent should add 0.03 per frame to jump_speed"
        );
        assert_eq!(course.native.borrow().state, RiderMoveState::Glide);
        assert_eq!(course.native.borrow().prior_state, RiderMoveState::Jump);
        assert_eq!(course.native.borrow().jump_speed, RETAIL_RIDER_JUMP_SPEED);

        // Once h05 finishes, prior_state == Jump hands off to h04 (Recover).
        for _ in 0..180 {
            course.scene.update(0.016);
            course.tick(&mut session, 0.016, SkiingInput::default());
            if course.rider.pose.get() == RiderPose::Recover {
                break;
            }
        }
        assert_eq!(course.rider.pose.get(), RiderPose::Recover);
        assert_eq!(course.native.borrow().prior_state, RiderMoveState::Glide);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_native_rider_stumble_brakes_resumes_and_repositions_past_obstacle() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes =
            ComRc::<ISceneManager>::from_object(radiance::scene::DefaultSceneManager::new());
        let mut session = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let mut course = SkiingCourse::enter(&assets, &scenes, &session).unwrap();

        // Place obstacle 0 directly at the rider's starting ground position.
        let obs_size = course.obstacle_boxes[0].size;
        let max_dim = obs_size.x.max(obs_size.y).max(obs_size.z);
        let start_center = course
            .rider
            .collision_box(RiderPose::Glide)
            .translated(course.native.borrow().ground_pos)
            .center;
        course.obstacle_boxes[0].center = start_center;
        course.frame_clock.ticks = 0.;
        course.tick(&mut session, 0., SkiingInput::default());
        assert_eq!(course.native.borrow().state, RiderMoveState::Stumble);
        assert_eq!(course.rider.pose.get(), RiderPose::Stumble);

        // Brake down to <= 0 at 0.12 * ticks per frame (10.86 / 0.12 = 90.5 ticks).
        course.frame_clock.ticks = 1.;
        let mut entered_resume = false;
        let mut jumped_past_obstacle = false;
        for _ in 0..120 {
            let before_dist = course.native.borrow().route_distance;
            course.tick(&mut session, 0.01, SkiingInput::default());
            let native = course.native.borrow();
            if native.state == RiderMoveState::Glide
                && native.prior_state == RiderMoveState::Stumble
            {
                entered_resume = true;
                assert_eq!(course.rider.pose.get(), RiderPose::Resume);
                if native.route_distance - before_dist >= 2. * max_dim - 1. {
                    jumped_past_obstacle = true;
                }
                break;
            }
        }
        assert!(
            entered_resume,
            "stumble should brake to <= 0 and enter h01 Resume"
        );
        // Keep obstacle 0 right under ground_pos on the next frame to guarantee
        // the prior_state == Stumble clearance repositioner fires (+2 * max_dim).
        if !jumped_past_obstacle {
            let ground = course.native.borrow().ground_pos;
            let before_dist = course.native.borrow().route_distance;
            course.obstacle_boxes[0].center = course
                .rider
                .collision_box(RiderPose::Resume)
                .translated(ground)
                .center;
            course.tick(&mut session, 0.01, SkiingInput::default());
            assert!(
                course.native.borrow().route_distance - before_dist >= 2. * max_dim - 1.,
                "prior_state == Stumble must advance route_distance by 2 * max_dim and snap via 0x531160"
            );
        }
        // Passive recovery adds +0.12 per frame back toward 10.86.
        let speed_after_resume = course.native.borrow().speed;
        assert!(speed_after_resume > 0. && speed_after_resume < RETAIL_RIDER_BASE_SPEED);
        // Once h01 finishes, prior_state clears and h02 Glide resumes.
        for _ in 0..240 {
            course.scene.update(0.016);
            course.tick(&mut session, 0.01, SkiingInput::default());
            if course.rider.pose.get() == RiderPose::Glide {
                break;
            }
        }
        assert_eq!(course.rider.pose.get(), RiderPose::Glide);
        assert_eq!(course.native.borrow().prior_state, RiderMoveState::Glide);
        // Retail never hides obstacles on contact.
        course.update(&session);
        assert!(course.obstacles.iter().all(|entity| entity.visible()));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_skiing_native_rider_halfway_boost_and_route_end_gate() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        ));
        let scenes =
            ComRc::<ISceneManager>::from_object(radiance::scene::DefaultSceneManager::new());
        let mut session = SkiingSession::new(true, None, Default::default(), [false; 3]);
        let mut course = SkiingCourse::enter(&assets, &scenes, &session).unwrap();
        // Keep the boost-cap probe unobstructed so speed climbs cleanly to 28.86.
        course.obstacle_boxes.clear();

        let boost = SkiingInput {
            accel: 1.,
            ..Default::default()
        };
        // Boost is ignored before halfway.
        course.tick(&mut session, 0.01, boost);
        assert_eq!(course.native.borrow().speed, RETAIL_RIDER_BASE_SPEED);

        // Once halfway_reached is true, each Glide frame adds +0.2 up to 28.86.
        {
            let mut native = course.native.borrow_mut();
            native.halfway_reached = true;
            native.route_distance = course.track.length() * 0.5;
            native.ground_pos = course
                .track
                .sample_at_or_after(native.route_distance)
                .unwrap()
                .1;
        }
        course.tick(&mut session, 0.01, boost);
        assert!(
            (course.native.borrow().speed - (RETAIL_RIDER_BASE_SPEED + RETAIL_RIDER_BOOST_STEP))
                .abs()
                < 1e-4
        );
        for _ in 0..100 {
            course.tick(&mut session, 0.001, boost);
        }
        assert_eq!(course.native.borrow().speed, RETAIL_RIDER_MAX_SPEED);

        // Crossing past track.length() trips the 0x52dc40 end-of-route gate,
        // sets ended = true, clears halfway_reached, and finishes with won = true.
        {
            let mut native = course.native.borrow_mut();
            native.route_distance = course.track.length() + 1.;
        }
        course.tick(&mut session, 0.01, SkiingInput::default());
        assert!(course.native.borrow().ended);
        assert!(!course.native.borrow().halfway_reached);
        assert_eq!(course.native.borrow().state, RiderMoveState::Finish);
        assert!(matches!(
            session.phase(),
            SkiingPhase::Finished { won: true, .. }
        ));
        assert!(session.snowball_pose().is_none());

        // Post-finish coast brakes in place (ended == true) until Stopped (c01).
        let end_pos = course.native.borrow().ground_pos;
        for _ in 0..100 {
            course.step_finish();
            if course.finish_stopped() {
                break;
            }
        }
        assert!(course.finish_stopped());
        assert_eq!(course.rider.pose.get(), RiderPose::Stopped);
        assert_eq!(
            Vec3::sub(&course.native.borrow().ground_pos, &end_pos).norm(),
            0.
        );
    }
}

impl SkiingCourse {
    pub(super) fn install_hud(&mut self, assets: &AssetManager, uploader: &SpriteUploader) {
        match SkiingHud::load(assets.vfs(), uploader) {
            Ok(hud) => self.hud = Some(hud),
            Err(error) => log::warn!("Cannot load PAL3 Skiing HUD; using text: {error:#}"),
        }
    }

    pub(super) fn draw_hud(
        &mut self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        session: &SkiingSession,
        countdown_started: bool,
        frozen_time: Option<f32>,
    ) -> bool {
        let Some(hud) = &mut self.hud else {
            return false;
        };
        match hud.draw(ui, textures, session, countdown_started, frozen_time) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("Cannot draw PAL3 Skiing HUD; using text: {error:#}");
                self.hud = None;
                false
            }
        }
    }

    pub(crate) fn update(&self, session: &SkiingSession) {
        self.update_with_finish(session, None);
    }

    pub(super) fn update_with_finish(&self, session: &SkiingSession, coast: Option<&FinishCoast>) {
        let (ground, camera_progress) = if let Some(coast) = coast {
            let pose = if coast.default_pose {
                RiderPose::Stopped
            } else {
                RiderPose::Glide
            };
            if self.rider.pose.get() != pose {
                self.rider.play(pose);
            }
            self.place(
                &self.skier,
                coast.distance,
                session.player_lane(),
                4. + session.jump_height() * 50.,
            );
            let progress = coast.distance / SKIING_COURSE_LENGTH;
            let (ground, _) = self.track.placement(progress, session.player_lane(), 0.);
            (ground, session.progress())
        } else {
            let native = self.native.borrow();
            let position = native.render_position();
            let target = Vec3::add(&position, &native.look_direction(&self.track));
            self.skier
                .transform()
                .borrow_mut()
                .set_position(&position)
                .look_at(&target);
            (native.ground_pos, native.progress(&self.track))
        };
        let snowball = session.snowball_pose();
        self.snowball.set_visible(snowball.is_some());
        if let Some(ball) = snowball {
            let (on_track, ahead) =
                self.track
                    .placement(ball.distance / self.track.length(), 0., 0.);
            let position = Vec3::new(ball.position.x, ball.position.y + 66., ball.position.z);
            self.snowball
                .transform()
                .borrow_mut()
                .set_position(&position)
                .look_at(&Vec3::add(&position, &Vec3::sub(&ahead, &on_track)));
        }
        for entity in &self.obstacles {
            entity.set_visible(true);
        }
        for ((entity, bounds), treasure) in self
            .treasures
            .iter()
            .zip(&self.treasure_boxes)
            .zip(session.treasures())
        {
            let visible = bounds.is_some() && !treasure.collected && !treasure.already_owned;
            entity.set_visible(visible);
            if visible {
                entity
                    .transform()
                    .borrow_mut()
                    .clear_rotation()
                    .rotate_axis_angle_local(&Vec3::UP, self.treasure_yaw_deg.to_radians());
            }
        }
        let pose = self.chase.borrow_mut().advance(ground, camera_progress);
        pose.apply(&mut self.scene.camera_mut());
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ISceneManager) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(self, scenes: &ISceneManager) {
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
    }
}
