use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result, bail};
use radiance::ui::{UiInspectionCollector, UiInspector, UiRect, UiScreenId};
use radiance_scripting::{TextureResolver, services::sprite::SpriteUploader};

use crate::openpal3::{
    asset_manager::AssetManager, loaders::stats::StatsData, states::global_state::GlobalState,
};

use super::{
    ending_exp::ExpPanelOverlay,
    ending_gains::{GainLabels, GainNoticeOverlay},
    ending_group::{DefeatPresentation, EndingEvent, VictoryEvent, VictoryPresentation},
    ending_music::EndingMusicState,
    ending_rewards::{RewardLabels, RewardNoticeOverlay},
    ending_ui::{EndingOverlay, EndingUiInput},
    lifecycle::BattleOutcome,
    settlement::SettlementReport,
};

pub(super) struct ResultArtwork {
    ending: EndingOverlay,
    experience: ExpPanelOverlay,
    gains: GainNoticeOverlay,
    rewards: RewardNoticeOverlay,
    gain_labels: GainLabels,
    reward_labels: RewardLabels,
    textures: Rc<RefCell<dyn TextureResolver>>,
}

impl ResultArtwork {
    pub(super) fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        textures: Rc<RefCell<dyn TextureResolver>>,
    ) -> Result<Self> {
        Ok(Self {
            ending: EndingOverlay::load(assets, uploader)?,
            experience: ExpPanelOverlay::load(assets, uploader)?,
            gains: GainNoticeOverlay::load(assets, uploader)?,
            rewards: RewardNoticeOverlay::load(assets, uploader)?,
            gain_labels: GainLabels::load(assets)?,
            reward_labels: RewardLabels::load(assets)?,
            textures,
        })
    }

    pub(super) fn overlays(self: &Rc<Self>) -> EndingUiOverlays {
        EndingUiOverlays {
            artwork: self.clone(),
            ending: self.ending.clone(),
            gains: self.gains.clone(),
            rewards: self.rewards.clone(),
            inspection_frame: 0,
        }
    }

    pub(super) fn presentation(self: &Rc<Self>) -> TrialResultUi {
        TrialResultUi {
            overlays: self.overlays(),
            group: None,
            music: EndingMusicState::default(),
            time: None,
        }
    }
}

pub(super) struct EndingUiOverlays {
    artwork: Rc<ResultArtwork>,
    ending: EndingOverlay,
    gains: GainNoticeOverlay,
    rewards: RewardNoticeOverlay,
    inspection_frame: u64,
}

impl EndingUiOverlays {
    pub(super) fn apply_victory(
        &mut self,
        group: &VictoryPresentation,
        events: &[VictoryEvent],
    ) -> Result<()> {
        for event in events {
            match event {
                VictoryEvent::Ui(step) => self.ending.apply(step),
                VictoryEvent::Gain { index, step } => {
                    self.gains.apply(
                        group.gain_notice(*index).context("Missing gain notice")?,
                        step,
                    );
                }
                VictoryEvent::Reward { index, step } => {
                    self.rewards.apply(
                        group
                            .reward_notice(*index)
                            .context("Missing reward notice")?,
                        step,
                    );
                }
                VictoryEvent::Music(_) => {}
            }
        }
        Ok(())
    }

    pub(super) fn apply_defeat(&mut self, events: &[EndingEvent]) {
        for event in events {
            if let EndingEvent::Ui(step) = event {
                self.ending.apply(step);
            }
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &imgui::Ui,
        victory: Option<&VictoryPresentation>,
    ) -> Result<()> {
        let [width, height] = ui.io().display_size;
        if !width.is_finite() || !height.is_finite() {
            bail!("Invalid result UI viewport");
        }
        let scale = (width / 800.).min(height / 600.);
        if scale > 0. {
            let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
            let mut inspection = (std::env::var_os("YAOBOW_UI_INSPECTOR").as_deref()
                == Some(std::ffi::OsStr::new("1")))
            .then(|| {
                self.inspection_frame += 1;
                UiInspectionCollector::new(
                    UiScreenId(12),
                    self.inspection_frame,
                    UiRect::new(0., 0., width, height),
                    ui.io().display_framebuffer_scale,
                )
            });
            let mut textures = self.artwork.textures.borrow_mut();
            self.ending
                .draw(ui, &mut *textures, origin, scale, inspection.as_mut())?;
            if let Some(group) = victory {
                self.artwork.experience.draw(
                    group.panel(),
                    ui,
                    &mut *textures,
                    origin,
                    scale,
                    inspection.as_mut(),
                )?;
                self.gains
                    .draw(ui, &mut *textures, origin, scale, inspection.as_mut())?;
                self.rewards
                    .draw(ui, &mut *textures, origin, scale, inspection.as_mut())?;
            }
            if let Some(inspection) = inspection {
                let frame = inspection.finish();
                if frame.layers.iter().any(|layer| !layer.trees.is_empty()) {
                    UiInspector::draw_passive(ui, &frame);
                }
            }
        }
        Ok(())
    }
}

enum ResultGroup {
    Victory(VictoryPresentation),
    Defeat(DefeatPresentation),
}

/// Read-only UI groups on the trial's frozen arena, not the native actor,
/// camera or in-flight casting handoff. Settlement remains owned by the trial.
pub(super) struct TrialResultUi {
    overlays: EndingUiOverlays,
    group: Option<ResultGroup>,
    music: EndingMusicState,
    time: Option<f32>,
}

impl TrialResultUi {
    #[cfg(test)]
    pub(super) fn time_for_test(&self) -> Option<f32> {
        self.time
    }

    pub(super) fn start(
        &mut self,
        outcome: BattleOutcome,
        report: &SettlementReport,
        data: &StatsData,
    ) -> Result<()> {
        if self.group.is_some() {
            bail!("Result UI was already started");
        }
        self.group = Some(match outcome {
            BattleOutcome::Victory => ResultGroup::Victory(VictoryPresentation::new(
                0.,
                report,
                &self.overlays.artwork.gain_labels,
                &self.overlays.artwork.reward_labels,
                data,
            )?),
            BattleOutcome::Defeat => ResultGroup::Defeat(DefeatPresentation::new(0.)?),
            BattleOutcome::Other => bail!("Unsupported trial result UI"),
        });
        Ok(())
    }

    pub(super) fn advance_and_draw(
        &mut self,
        state: &mut GlobalState,
        ui: &imgui::Ui,
        delta: f32,
    ) -> Result<bool> {
        if !delta.is_finite() || delta < 0. {
            bail!("Invalid result UI frame delta");
        }
        let now = self.time.map_or(0., |time| time + delta);
        if !now.is_finite() {
            bail!("Invalid result UI clock");
        }
        let input = EndingUiInput {
            pressed: if matches!(self.group, Some(ResultGroup::Defeat(_))) {
                super::ending_ui::defeat_input_pressed(ui)
            } else {
                ui.is_mouse_clicked(imgui::MouseButton::Left)
                    || ui.is_key_pressed_no_repeat(imgui::Key::Enter)
                    || ui.is_key_pressed_no_repeat(imgui::Key::Space)
            },
            ..Default::default()
        };
        let group = self.group.as_mut().context("Result UI has not started")?;
        self.time = Some(now);
        let finished = match group {
            ResultGroup::Victory(group) => {
                let step = group.advance_to(now, input, true, true, &mut self.music)?;
                self.overlays.apply_victory(group, &step.events)?;
                for event in &step.events {
                    match event {
                        VictoryEvent::Ui(step) => step.play_audio(state)?,
                        VictoryEvent::Music(step) => {
                            step.apply(&mut [Some(state.bgm_source()), None, None]);
                        }
                        VictoryEvent::Gain { step, .. } => step.play_audio(state)?,
                        VictoryEvent::Reward { step, .. } => step.play_audio(state)?,
                    }
                }
                group.advance_rows_to(now, true)?;
                group.advance_gauges(delta, true)?;
                // Native victory gates group23, not EXP counters or gauges.
                !step.active
            }
            ResultGroup::Defeat(group) => {
                let step = group.advance_to(now, input, true, true, &mut self.music)?;
                self.overlays.apply_defeat(&step.events);
                for event in &step.events {
                    match event {
                        EndingEvent::Ui(step) => step.play_audio(state)?,
                        EndingEvent::Music(step) => {
                            step.apply(&mut [Some(state.bgm_source()), None, None]);
                        }
                    }
                }
                !step.active
            }
        };
        let victory = match group {
            ResultGroup::Victory(group) => Some(&*group),
            ResultGroup::Defeat(_) => None,
        };
        self.overlays.draw(ui, victory)?;
        Ok(finished)
    }
}
