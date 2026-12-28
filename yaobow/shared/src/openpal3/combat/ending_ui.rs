use anyhow::{Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::openpal3::{asset_manager::AssetManager, states::global_state::GlobalState};

use super::{audio_playback::AudioCue, camera::Ending};

pub(super) fn defeat_input_pressed(ui: &imgui::Ui) -> bool {
    // Both originals scan the physical input records, not just menu bindings.
    imgui::Key::VARIANTS
        .into_iter()
        .take_while(|&key| key != imgui::Key::GamepadStart)
        .any(|key| ui.is_key_pressed_no_repeat(key))
        || [
            imgui::MouseButton::Left,
            imgui::MouseButton::Right,
            imgui::MouseButton::Middle,
            imgui::MouseButton::Extra1,
            imgui::MouseButton::Extra2,
        ]
        .into_iter()
        .any(|button| ui.is_mouse_clicked(button))
}

/// Native 0x540210 crops standalone bitmaps with a half-texel bias.
/// Decoding bottom-origin TGAs reverses the native V interval.
pub(in crate::openpal3) fn bitmap_uv(texture: [i32; 2], size: [f32; 2]) -> [f32; 4] {
    [
        0.,
        1. - (size[1] - 0.5) / texture[1] as f32,
        (size[0] - 0.5) / texture[0] as f32,
        1.,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndingUiKind {
    Banner(Ending),
    FadeOut,
    FadeIn,
    Wait,
    /// Panel admission only; experience/drop tasks belong to the group host.
    Rewards,
    RewardNotice,
}

#[derive(Default, Clone, Copy)]
pub struct EndingUiInput {
    /// Native 0x402b00 tests press edges, not held keys/buttons.
    pub pressed: bool,
    pub cancelled: bool,
    pub rewards_finished: bool,
}

#[derive(Default)]
pub struct EndingUiStep {
    pub banner: Option<(Ending, bool)>,
    pub fade: Option<[u8; 4]>,
    pub sound: Option<AudioCue>,
    pub hide_party_ui: bool,
    pub hide_command_ui: bool,
    pub clear_commands: bool,
    pub show_rewards: bool,
    pub reward_notice: Option<bool>,
    /// Completion of this callback, not of aggregate group23/25.
    pub finished: bool,
}

impl EndingUiStep {
    pub fn play_audio(&self, state: &mut GlobalState) -> std::io::Result<()> {
        if let Some(sound) = &self.sound {
            sound.play(state)?;
        }
        Ok(())
    }
}

/// Native 0x501e60/501f30 banners, 0x502000/5020d0 fades,
/// 0x4fce00 wait and 0x502430 reward-panel admission/wait.
/// The group scheduler supplies the actual activation time and duration.
pub struct EndingUiTask {
    kind: EndingUiKind,
    start: f32,
    duration: f32,
    rgb: [u8; 3],
    last_time: Option<f32>,
    initialized: bool,
    finished: bool,
}

impl EndingUiTask {
    pub(super) fn activate_at(&mut self, start: f32) -> Result<()> {
        if !start.is_finite() || self.last_time.is_some() {
            bail!("Cannot activate an already dispatched ending UI task");
        }
        self.start = start;
        Ok(())
    }

    pub fn new(kind: EndingUiKind, start: f32, duration: f32, rgb: [u8; 3]) -> Result<Self> {
        if !start.is_finite() || !duration.is_finite() || duration <= 0. {
            bail!("Invalid ending UI task clock");
        }
        Ok(Self {
            kind,
            start,
            duration,
            rgb,
            last_time: None,
            initialized: false,
            finished: false,
        })
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        group_valid: bool,
    ) -> Result<EndingUiStep> {
        if !group_valid
            || !now.is_finite()
            || now < self.start
            || self.last_time.is_some_and(|last| now < last)
        {
            bail!("Invalidated ending UI task or clock");
        }
        self.last_time = Some(now);
        let mut step = EndingUiStep::default();
        if self.finished {
            step.finished = true;
            return Ok(step);
        }
        // These callbacks initialize and return, even if input/cancellation
        // is already present or the first update arrives after the duration.
        if !self.initialized {
            self.initialized = true;
            match self.kind {
                EndingUiKind::Banner(ending) => {
                    step.banner = Some((ending, true));
                    step.hide_party_ui = true;
                    step.hide_command_ui = true;
                    step.clear_commands = true;
                    step.sound = Some(AudioCue {
                        name: match ending {
                            Ending::Victory => "wa012",
                            Ending::Defeat => "wa013",
                        }
                        .into(),
                    });
                }
                EndingUiKind::Rewards => step.show_rewards = true,
                EndingUiKind::RewardNotice => step.reward_notice = Some(true),
                _ => {}
            }
            return Ok(step);
        }
        let elapsed = f64::from(now) - f64::from(self.start);
        // The generic wait accepts equality; banners, fades and the reward
        // admission callback require strictly greater elapsed time.
        let timed_out = if self.kind == EndingUiKind::Wait {
            elapsed >= f64::from(self.duration)
        } else {
            elapsed > f64::from(self.duration)
        };

        self.finished = input.cancelled || input.pressed || timed_out;
        match self.kind {
            EndingUiKind::Banner(ending) if self.finished => {
                step.banner = Some((ending, false));
            }
            EndingUiKind::FadeOut | EndingUiKind::FadeIn => {
                let fraction = elapsed / f64::from(self.duration);
                let alpha = if self.kind == EndingUiKind::FadeOut {
                    if self.finished { 255. } else { fraction * 255. }
                } else if self.finished {
                    0.
                } else {
                    (1. - fraction) * 255.
                };
                // Original fade setter 0x4dfff0 truncates, unlike combat's
                // round-to-nearest integer helper.
                step.fade = Some([
                    self.rgb[0],
                    self.rgb[1],
                    self.rgb[2],
                    (alpha as f32).clamp(0., 255.) as u8,
                ]);
            }
            EndingUiKind::Rewards => self.finished |= input.rewards_finished,
            EndingUiKind::RewardNotice if self.finished => step.reward_notice = Some(false),
            _ => {}
        }
        step.finished = self.finished;
        Ok(step)
    }
}

/// Persistent compositor state across ending callbacks. Reward rows and the
/// battle's command/party widgets remain owned by their respective UI hosts.
#[derive(Clone)]
pub struct EndingOverlay {
    sprites: [ComRc<ISprite>; 2],
    banner: Option<Ending>,
    fade: [u8; 4],
}

impl EndingOverlay {
    pub fn load(assets: &AssetManager, uploader: &SpriteUploader) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Ending overlay is only verified for PAL3 and PAL3A");
        }
        let load = |name| -> Result<_> {
            let bytes = assets
                .vfs()
                .read_to_end(format!("/basedata/basedata/ui/combat/result/{name}.tga"))?;
            let rgba =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
            uploader
                .upload(rgba.to_vec(), rgba.width(), rgba.height())
                .ok_or_else(|| anyhow::anyhow!("Cannot upload ending banner {name}"))
        };
        Ok(Self {
            sprites: [load("bigwin")?, load("biglose")?],
            banner: None,
            fade: [0; 4],
        })
    }

    pub fn apply(&mut self, step: &EndingUiStep) {
        if let Some((ending, visible)) = step.banner {
            if visible {
                self.banner = Some(ending);
            } else if self.banner == Some(ending) {
                self.banner = None;
            }
        }

        if let Some(fade) = step.fade {
            self.fade = fade;
        }
    }

    /// The caller provides the existing 800x600 canvas transform. Paint has
    /// no timing, input or settlement side effects and never loads textures.
    pub fn draw(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        origin: [f32; 2],
        scale: f32,
    ) -> Result<()> {
        if !scale.is_finite() || scale <= 0. || origin.iter().any(|v| !v.is_finite()) {
            bail!("Invalid ending overlay canvas");
        }
        if let Some(ending) = self.banner {
            let sprite = &self.sprites[usize::from(ending == Ending::Defeat)];
            let texture = textures
                .resolve(i64::from(sprite.com_id()))
                .ok_or_else(|| anyhow::anyhow!("Ending banner texture is unavailable"))?;
            let uv = bitmap_uv([sprite.width(), sprite.height()], [256., 512.]);
            // Native 0x516940: the control's rectangle is not centered by
            // the texture width and deliberately overhangs the canvas top.
            ui.get_background_draw_list()
                .add_image(
                    texture,
                    [origin[0] + 150. * scale, origin[1] - 50. * scale],
                    [origin[0] + 406. * scale, origin[1] + 462. * scale],
                )
                .uv_min([uv[0], uv[1]])
                .uv_max([uv[2], uv[3]])
                .build();
        }
        if self.fade[3] != 0 {
            ui.get_foreground_draw_list()
                .add_rect(
                    [0., 0.],
                    ui.io().display_size,
                    imgui::ImColor32::from_rgba(
                        self.fade[0],
                        self.fade[1],
                        self.fade[2],
                        self.fade[3],
                    ),
                )
                .filled(true)
                .build();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defeat_skip_accepts_fresh_keyboard_and_mouse_input() {
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();

        context.io_mut().add_key_event(imgui::Key::A, true);
        assert!(defeat_input_pressed(context.frame()));
        context.render();
        assert!(!defeat_input_pressed(context.frame()));
        context.render();

        context
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Right, true);
        assert!(defeat_input_pressed(context.frame()));
        context.render();
    }

    #[test]
    fn bitmap_crops_padding_without_scaling_and_keeps_native_half_texel_bias() {
        for (texture, size, expected) in [
            ([512, 128], [358., 90.], [0., 0.30078125, 0.6982421875, 1.]),
            ([64, 128], [64., 67.], [0., 0.48046875, 0.9921875, 1.]),
            ([64, 64], [46., 46.], [0., 0.2890625, 0.7109375, 1.]),
            (
                [256, 512],
                [256., 512.],
                [0., 0.0009765625, 0.998046875, 1.],
            ),
        ] {
            assert_eq!(bitmap_uv(texture, size), expected);
        }
    }

    #[test]
    #[ignore = "requires PAL3_BITMAP_ORACLE from local original 0x540210"]
    fn bitmap_uvs_match_original_paint_packets() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BITMAP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let texture = std::array::from_fn(|i| case["texture"][i].as_i64().unwrap() as i32);
            let size = std::array::from_fn(|i| case["size"][i].as_f64().unwrap() as f32);
            let quad = &case["quad"];
            assert_eq!(
                bitmap_uv(texture, size),
                [
                    quad[4].as_f64().unwrap() as f32,
                    1. - quad[7].as_f64().unwrap() as f32,
                    quad[6].as_f64().unwrap() as f32,
                    1. - quad[5].as_f64().unwrap() as f32,
                ],
                "{case}",
            );
        }
    }

    #[test]
    fn ending_ui_initializes_before_accepting_input_and_finishes_only_once() {
        let mut task =
            EndingUiTask::new(EndingUiKind::Banner(Ending::Victory), 17., 3., [0; 3]).unwrap();
        let first = task
            .advance_to(
                21.,
                EndingUiInput {
                    pressed: true,
                    cancelled: true,
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        assert_eq!(first.banner, Some((Ending::Victory, true)));
        assert!(first.sound.is_some());
        assert!(!first.finished);
        assert!(
            task.advance_to(20., EndingUiInput::default(), true)
                .is_err()
        );
        assert!(
            task.advance_to(21., EndingUiInput::default(), false)
                .is_err()
        );
        let done = task
            .advance_to(21., EndingUiInput::default(), true)
            .unwrap();
        assert_eq!(done.banner, Some((Ending::Victory, false)));
        assert!(done.finished && done.sound.is_none());
        let after = task
            .advance_to(22., EndingUiInput::default(), true)
            .unwrap();
        assert!(after.finished);
        assert!(after.banner.is_none() && after.sound.is_none());
        assert!(!after.clear_commands);
    }

    #[test]
    fn ending_ui_duration_equality_differs_from_generic_wait() {
        for kind in [
            EndingUiKind::Banner(Ending::Defeat),
            EndingUiKind::FadeOut,
            EndingUiKind::FadeIn,
            EndingUiKind::Wait,
            EndingUiKind::Rewards,
        ] {
            let mut task = EndingUiTask::new(kind, 17., 1., [0; 3]).unwrap();
            let first = task
                .advance_to(
                    17.,
                    EndingUiInput {
                        rewards_finished: true,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            assert!(!first.finished);
            assert_eq!(first.show_rewards, kind == EndingUiKind::Rewards);
            let equal = task
                .advance_to(18., EndingUiInput::default(), true)
                .unwrap();
            assert_eq!(equal.finished, kind == EndingUiKind::Wait);
            if kind == EndingUiKind::FadeOut {
                assert_eq!(equal.fade, Some([0, 0, 0, 255]));
            }
            assert!(
                task.advance_to(18.01, EndingUiInput::default(), true)
                    .unwrap()
                    .finished
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ENDING_UI_ORACLE from the original executable"]
    fn ending_ui_callbacks_match_original_banner_fade_wait_and_reward_admission() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENDING_UI_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["cases"].as_array().unwrap() {
            let kind = match case["kind"].as_str().unwrap() {
                "victory" => EndingUiKind::Banner(Ending::Victory),
                "defeat" => EndingUiKind::Banner(Ending::Defeat),
                "fade_out" => EndingUiKind::FadeOut,
                "fade_in" => EndingUiKind::FadeIn,
                "wait" => EndingUiKind::Wait,
                "rewards" => EndingUiKind::Rewards,
                _ => panic!("Unknown native UI callback"),
            };
            let mut task = EndingUiTask::new(
                kind,
                case["start"].as_f64().unwrap() as f32,
                case["duration"].as_f64().unwrap() as f32,
                [0x12, 0x34, 0x56],
            )
            .unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let report = task
                    .advance_to(
                        frame["time"].as_f64().unwrap() as f32,
                        EndingUiInput {
                            pressed: frame["pressed"].as_bool().unwrap(),
                            cancelled: frame["cancelled"].as_bool().unwrap(),
                            rewards_finished: frame["panel_done"].as_bool().unwrap(),
                        },
                        true,
                    )
                    .unwrap();
                assert_eq!(
                    report.finished,
                    frame["done"].as_bool().unwrap(),
                    "case {case}, frame {frames}"
                );
                let events = frame["events"].as_array().unwrap();
                let banner = events.iter().find(|e| e[0] == "banner").map(|e| {
                    (
                        if e[1].as_bool().unwrap() {
                            Ending::Victory
                        } else {
                            Ending::Defeat
                        },
                        e[2].as_bool().unwrap(),
                    )
                });
                assert_eq!(report.banner, banner);
                assert_eq!(
                    report.sound.as_ref().map(|cue| cue.name.as_str()),
                    events
                        .iter()
                        .find(|e| e[0] == "sound")
                        .map(|e| e[1].as_str().unwrap())
                );
                assert_eq!(
                    report.hide_party_ui,
                    events.iter().any(|e| e[0] == "party_ui" && e[1] == false)
                );
                assert_eq!(
                    report.hide_command_ui,
                    events.iter().any(|e| e[0] == "command_ui" && e[1] == false)
                );
                assert_eq!(
                    report.clear_commands,
                    events.iter().any(|e| e[0] == "clear_commands")
                );
                assert_eq!(
                    report.show_rewards,
                    events
                        .iter()
                        .any(|e| e[0] == "reward_panel" && e[1] == true)
                );
                if matches!(kind, EndingUiKind::FadeOut | EndingUiKind::FadeIn) {
                    if let Some(fade) = report.fade {
                        assert_eq!(
                            fade,
                            std::array::from_fn(|i| {
                                frame["fade"][if i == 3 { 3 } else { 2 - i }]
                                    .as_u64()
                                    .unwrap() as u8
                            }),
                            "case {case}, frame {frames}"
                        );
                    } else {
                        assert!(!report.finished);
                    }
                } else {
                    assert!(report.fade.is_none());
                }
                frames += 1;
            }
        }
        assert!(frames > 0);
    }
}
