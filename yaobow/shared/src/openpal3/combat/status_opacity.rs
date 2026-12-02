use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::comdef::IEntity;

use crate::openpal3::{comdef::IRoleController, scene::RoleController};

use super::{blink_travel::BlinkAlpha, ending_group::EndingGroup};

#[derive(Clone)]
struct OpacityRestore {
    start: f32,
    captured: Option<f32>,
    finished: bool,
}

impl OpacityRestore {
    fn advance_to(&mut self, now: f32, current: f32) -> Vec<(bool, f32)> {
        if self.finished {
            return Vec::new();
        }
        let captured = *self.captured.get_or_insert(current);
        if captured >= 0.99 {
            self.finished = true;
            return Vec::new();
        }
        let elapsed = f64::from(now) - f64::from(self.start);
        let alpha = (f64::from(captured) + (1. - f64::from(captured)) * elapsed.min(1.)) as f32;
        let mut requests = vec![(true, alpha)];
        if elapsed > 1. {
            requests.push((false, 1.));
            self.finished = true;
        }
        requests
    }
}

/// Native group22 / 0x501410: unowned, one-second restore, even if cancelled.
/// Capture occurs on first dispatch, not at condition-clear admission.
pub(in crate::openpal3) struct ActorOpacityRestore {
    controller: ComRc<IRoleController>,
    task: OpacityRestore,
    group: EndingGroup,
}

impl ActorOpacityRestore {
    pub fn new(entity: ComRc<IEntity>, start: f32) -> Result<Self> {
        let controller = RoleController::get_role_controller(entity)
            .context("Missing opacity restore controller")?;
        Ok(Self {
            controller,
            task: OpacityRestore {
                start,
                captured: None,
                finished: false,
            },
            group: EndingGroup::new(start, &[0.])?,
        })
    }

    pub fn active(&self) -> bool {
        self.group.active()
    }

    pub fn advance_to(&mut self, now: f32, cancelled: bool) -> Result<()> {
        let role = self.controller.inner::<RoleController>();
        self.group.advance_to(now, cancelled, true, |_, _, _| {
            let previous = role.model_alpha();
            let mut next = self.task.clone();
            // Both native writes on completion restore the same opaque property.
            if let Some(&(enabled, value)) = next.advance_to(now, previous.unwrap_or(1.)).last() {
                let alpha = match BlinkAlpha::from_native_request(enabled, value) {
                    BlinkAlpha::Opaque => None,
                    BlinkAlpha::Translucent(value) => Some(value),
                };
                if !role.set_model_alpha(alpha) {
                    bail!("Cannot apply opacity restore");
                }
            }
            self.task = next;
            Ok(self.task.finished)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3_VICTORY_OPACITY_ORACLE; original condition setter and central scheduler"]
    fn restore_matches_native_victory_clear_and_cancelled_group_scheduler() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_VICTORY_OPACITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            assert_eq!(case["after"]["condition23"], false);
            if !case["enabled"].as_bool().unwrap() {
                assert_eq!(case["after"]["groups"], 0);
                continue;
            }
            assert_eq!(case["after"]["owner"], -1);
            assert_eq!(case["after"]["cancelled"], false);
            let start = case["start"].as_f64().unwrap() as f32;
            let mut task = OpacityRestore {
                start,
                captured: None,
                finished: false,
            };
            let mut group = EndingGroup::new(start, &[0.]).unwrap();
            let initial = case["alpha"].as_f64().unwrap() as f32;
            let mut alpha = (initial != 1.).then_some(initial);
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                let mut writes = Vec::new();
                group
                    .advance_to(now, case["cancel"].as_bool().unwrap(), true, |_, _, _| {
                        for (enabled, value) in task.advance_to(now, alpha.unwrap_or(1.)) {
                            let enabled = enabled && value <= 0.98;
                            alpha = enabled.then_some(value);
                            writes.push((enabled, if enabled { value } else { 1. }));
                        }
                        Ok(task.finished)
                    })
                    .unwrap();
                let expected: Vec<_> = frame["writes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|write| {
                        (
                            write["enabled"].as_bool().unwrap(),
                            write["value"].as_f64().unwrap() as f32,
                        )
                    })
                    .collect();
                assert_eq!(writes, expected, "{case}");
                assert_eq!(group.active(), frame["active"].as_bool().unwrap(), "{case}");
                assert_eq!(alpha, frame["alpha"].as_f64().map(|value| value as f32));
            }
        }
    }
}
