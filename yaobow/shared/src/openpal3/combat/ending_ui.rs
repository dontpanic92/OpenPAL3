use anyhow::{Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::ui::{
    ControlKind, UiFrameInput, UiInspectionCollector, UiLayerId, UiNode, UiPaintContext, UiRect,
    UiSprite, UiSurface, UiTextureId, UiTree, UiTreeId,
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use crate::openpal3::{asset_manager::AssetManager, states::global_state::GlobalState};

use super::{audio_playback::AudioCue, camera::Ending};

pub(super) const ENDING_BACKGROUND_LAYER: UiLayerId = UiLayerId(0);
pub(super) const ENDING_BACKGROUND_NAME: &str = "Ending background";

pub(super) fn defeat_input_pressed(input: &UiFrameInput) -> bool {
    // Both originals scan the physical input records, not just menu bindings.
    input.any_physical_input_pressed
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
    banner_tree: UiTree,
    fade_tree: UiTree,
    banner_binding: u64,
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
        Ok(Self::new([load("bigwin")?, load("biglose")?]))
    }

    fn new(sprites: [ComRc<ISprite>; 2]) -> Self {
        let tree = |name, rect| {
            let mut node = UiNode::new(0, name, rect, ControlKind::Static);
            node.custom_paint = true;
            UiTree::from_node(node)
        };
        Self {
            sprites,
            banner: None,
            fade: [0; 4],
            banner_tree: tree("Ending banner", UiRect::new(0., 0., 256., 512.)),
            fade_tree: tree("Ending fade", UiRect::default()),
            banner_binding: 0,
        }
    }

    pub fn apply(&mut self, step: &EndingUiStep) {
        if let Some((ending, visible)) = step.banner {
            if visible {
                if self.banner != Some(ending) {
                    self.banner_binding += 1;
                    let node = self.banner_tree.root_mut();
                    node.set_binding_key(Some(self.banner_binding));
                    node.name = match ending {
                        Ending::Victory => "Victory banner",
                        Ending::Defeat => "Defeat banner",
                    }
                    .into();
                }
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
    pub fn draw_background(
        &self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        mut inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        if !scale.is_finite() || scale <= 0. || origin.iter().any(|v| !v.is_finite()) {
            bail!("Invalid ending overlay canvas");
        }
        let background = inspection.as_deref_mut().map(|inspection| {
            inspection.ensure_layer(ENDING_BACKGROUND_LAYER, ENDING_BACKGROUND_NAME, false)
        });
        if let Some(ending) = self.banner {
            let sprite = &self.sprites[usize::from(ending == Ending::Defeat)];
            let texture = UiTextureId(sprite.com_id());
            if !surface.has_texture(texture) {
                bail!("Ending banner texture is unavailable");
            }
            // Native 0x516940: the control's rectangle is not centered by
            // the texture width and deliberately overhangs the canvas top.
            let frame = self.banner_tree.artwork_frame(
                [origin[0] + 150. * scale, origin[1] - 50. * scale],
                scale,
                None,
                None,
            );
            let painter = |surface: &dyn UiSurface, ctx: UiPaintContext| {
                let uv = bitmap_uv([sprite.width(), sprite.height()], ctx.logical_size);
                ctx.painter(surface)
                    .sprite(UiSprite::new(texture, uv), ctx.local_bounds());
            };
            if let (Some(inspection), Some(layer)) = (inspection.as_deref_mut(), background) {
                inspection.layer_mut(layer).present_tree(
                    UiTreeId(0),
                    surface,
                    &self.banner_tree,
                    &frame,
                    Some(&painter),
                );
            } else {
                self.banner_tree.paint_frame_with(surface, &frame, &painter);
            }
        }
        Ok(())
    }

    pub fn draw_foreground(
        &mut self,
        surface: &dyn UiSurface,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        if self.fade[3] != 0 {
            let [width, height] = surface.viewport().size;
            self.fade_tree.root_mut().rect = UiRect::new(0., 0., width, height);
            let frame = self.fade_tree.artwork_frame([0.; 2], 1., None, None);
            let [r, g, b, a] = self.fade;
            let color = [
                f32::from(r) / 255.,
                f32::from(g) / 255.,
                f32::from(b) / 255.,
                f32::from(a) / 255.,
            ];
            let painter = |surface: &dyn UiSurface, ctx: UiPaintContext| {
                ctx.painter(surface)
                    .fill_rect(ctx.local_bounds(), color, 0.);
            };
            if let Some(inspection) = inspection {
                inspection.layer(UiLayerId(2), "Ending foreground", false, |layer| {
                    layer.present_tree(
                        UiTreeId(0),
                        surface,
                        &self.fade_tree,
                        &frame,
                        Some(&painter),
                    );
                });
            } else {
                self.fade_tree.paint_frame_with(surface, &frame, &painter);
            }
        }
        Ok(())
    }

    pub fn draw(
        &mut self,
        background: &dyn UiSurface,
        foreground: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        mut inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        self.draw_background(background, origin, scale, inspection.as_deref_mut())?;
        self.draw_foreground(foreground, inspection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_ending_banner_and_fade_keep_their_native_layers_and_bounds() {
        use std::rc::Rc;

        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance::{
            imgui::{ImguiUiSurface, TextureResolver},
            ui::{UiDrawLayer, UiInspectionHighlight, UiInspectionSpace, UiScreenId},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let uploader = SpriteUploader::new(&cache);
        let mut overlay = EndingOverlay::new(std::array::from_fn(|_| {
            uploader.upload(vec![255; 256 * 512 * 4], 256, 512).unwrap()
        }));
        let mut ctx = crate::test_imgui::context();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [1200., 600.];
        ctx.fonts().build_rgba32_texture();
        let mut render = |overlay: &mut EndingOverlay, inspect: bool| {
            let ui = ctx.frame();
            let mut capture = UiInspectionCollector::new(
                UiScreenId(12),
                1,
                UiRect::new(0., 0., 1200., 600.),
                [1.; 2],
            );
            let mut bg_textures = Textures;
            let mut fg_textures = Textures;
            let background = ImguiUiSurface::new(
                ui,
                None,
                Some(&mut bg_textures),
                UiDrawLayer::Background,
                1.,
            );
            let foreground = ImguiUiSurface::new(
                ui,
                None,
                Some(&mut fg_textures),
                UiDrawLayer::Foreground,
                1.,
            );
            overlay
                .draw(
                    &background,
                    &foreground,
                    [200., 0.],
                    1.,
                    inspect.then_some(&mut capture),
                )
                .unwrap();
            let vertices: Vec<Vec<_>> = ctx
                .render()
                .draw_lists()
                .map(|list| {
                    list.vtx_buffer()
                        .iter()
                        .map(|v| (v.pos, v.uv, v.col))
                        .collect()
                })
                .collect();
            (capture.finish(), vertices)
        };
        overlay.apply(&EndingUiStep {
            banner: Some((Ending::Victory, true)),
            ..Default::default()
        });
        let (initial, _) = render(&mut overlay, true);
        let target = initial.pick([351., 1.], UiInspectionSpace::Screen).unwrap();
        let mut highlight = UiInspectionHighlight::default();
        assert!(highlight.select(&initial, target));
        assert_eq!(
            initial.node(target).unwrap().bounds,
            UiRect::new(350., -50., 256., 512.)
        );
        overlay.apply(&EndingUiStep {
            fade: Some([10, 20, 30, 127]),
            ..Default::default()
        });
        let (fading, vertices) = render(&mut overlay, true);
        assert_eq!(vertices, render(&mut overlay, false).1);
        assert_eq!(vertices.len(), 2);
        assert_eq!(vertices[0][0].0, [350., -50.]);
        assert_eq!(vertices[0][2].0, [606., 462.]);
        assert_eq!(vertices[0][2].1, [255.5 / 256., 1.]);
        assert_eq!(vertices[1][0].0, [0., 0.]);
        assert_eq!(vertices[1][2].0, [1200., 600.]);
        assert_eq!(vertices[1][0].2, [10, 20, 30, 127]);
        let cover = fading.pick([351., 1.], UiInspectionSpace::Screen).unwrap();
        assert_eq!(fading.node(cover).unwrap().name, "Ending fade");

        overlay.apply(&EndingUiStep {
            banner: Some((Ending::Victory, false)),
            fade: Some([10, 20, 30, 0]),
            ..Default::default()
        });
        overlay.apply(&EndingUiStep {
            banner: Some((Ending::Defeat, true)),
            ..Default::default()
        });
        let (defeat, vertices) = render(&mut overlay, true);
        assert_eq!(vertices.len(), 1);
        let current = defeat.pick([351., 1.], UiInspectionSpace::Screen).unwrap();
        assert_eq!(defeat.node(current).unwrap().name, "Defeat banner");
        assert!(highlight.update(&defeat).is_none());
    }

    #[test]
    fn defeat_skip_accepts_fresh_keyboard_and_mouse_input() {
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();

        context.io_mut().add_key_event(imgui::Key::A, true);
        assert!(defeat_input_pressed(&radiance::imgui::frame_input(
            context.frame()
        )));
        context.render();
        assert!(!defeat_input_pressed(&radiance::imgui::frame_input(
            context.frame()
        )));
        context.render();

        context
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Right, true);
        assert!(defeat_input_pressed(&radiance::imgui::frame_input(
            context.frame()
        )));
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

    #[test]
    fn ending_overlay_paints_and_inspects_on_backend_independent_surfaces() {
        use std::{cell::RefCell, rc::Rc};

        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance::ui::{UiScreenId, UiViewport};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        #[derive(Default)]
        struct RecordingSurface {
            viewport: UiViewport,
            sprites: RefCell<Vec<(UiSprite, UiRect)>>,
            fills: RefCell<Vec<(UiRect, [f32; 4])>>,
        }

        impl UiSurface for RecordingSurface {
            fn dpi_scale(&self) -> f32 {
                1.
            }
            fn delta_time(&self) -> f32 {
                1. / 60.
            }
            fn elapsed_time(&self) -> f32 {
                0.
            }
            fn viewport(&self) -> UiViewport {
                self.viewport
            }
            fn has_texture(&self, _: UiTextureId) -> bool {
                true
            }
            fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
                self.sprites.borrow_mut().push((sprite, rect));
            }
            fn draw_symbol(&self, _: u32, _: UiRect) {}
            fn draw_texture(&self, _: i32, _: UiRect) {}
            fn draw_rect_filled(&self, rect: UiRect, color: [f32; 4], _: f32) {
                self.fills.borrow_mut().push((rect, color));
            }
            fn clip_rect(&self, _: UiRect, body: &mut dyn FnMut()) {
                body();
            }
            fn text_width(&self, size: f32, text: &str) -> f32 {
                text.len() as f32 * size * 0.5
            }
            fn text_height(&self, size: f32, _: f32, _: &str) -> f32 {
                size
            }
            fn draw_text(&self, _: f32, _: f32, _: f32, _: f32, _: [f32; 4], _: &str) {}
        }

        let viewport = UiViewport {
            size: [800., 600.],
            framebuffer_scale: [1., 1.],
        };
        let background = RecordingSurface {
            viewport,
            ..Default::default()
        };
        let foreground = RecordingSurface {
            viewport,
            ..Default::default()
        };
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let uploader = SpriteUploader::new(&cache);
        let mut overlay = EndingOverlay::new(std::array::from_fn(|_| {
            uploader.upload(vec![255; 256 * 512 * 4], 256, 512).unwrap()
        }));
        overlay.apply(&EndingUiStep {
            banner: Some((Ending::Victory, true)),
            fade: Some([16, 32, 48, 128]),
            ..Default::default()
        });
        let mut collector = UiInspectionCollector::new(
            UiScreenId(1),
            1,
            UiRect::new(0., 0., viewport.size[0], viewport.size[1]),
            viewport.framebuffer_scale,
        );

        overlay
            .draw(&background, &foreground, [0., 0.], 1., Some(&mut collector))
            .unwrap();

        assert_eq!(background.sprites.borrow().len(), 1);
        assert!(background.fills.borrow().is_empty());
        assert!(foreground.sprites.borrow().is_empty());
        assert_eq!(foreground.fills.borrow().len(), 1);
        assert_eq!(
            foreground.fills.borrow()[0].0,
            UiRect::new(0., 0., 800., 600.)
        );
        let frame = collector.finish();
        assert_eq!(frame.layers.len(), 2);
        assert_eq!(frame.layers[0].name, ENDING_BACKGROUND_NAME);
        assert_eq!(frame.layers[1].name, "Ending foreground");
    }
}
