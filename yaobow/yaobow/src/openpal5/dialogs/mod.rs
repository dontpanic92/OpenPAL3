//! Shared game-side OIRAMLOOK dialog controllers that bind game state to
//! generic [`crate::openpal5::ui::tree::UiTree`] controls without performing
//! manual sprite or text rendering.

pub mod ask_box;
pub mod difficulty;
pub mod save_load;

use radiance::ui::{
    UiEvent, UiInspectionCollector, UiLayerId, UiSurface, UiTree, UiTreeFrame, UiTreeId,
};

pub(super) struct PreparedDialog<'a> {
    pub tree: &'a UiTree,
    pub frame: UiTreeFrame,
}

impl PreparedDialog<'_> {
    pub fn present(
        &self,
        surface: &dyn UiSurface,
        inspection: &mut Option<UiInspectionCollector>,
        (id, name, modal): (u64, &str, bool),
    ) {
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(id), name, modal, |layer| {
                layer.present_tree(UiTreeId(1), surface, self.tree, &self.frame, None);
            });
        } else {
            self.tree.paint_frame(surface, &self.frame);
        }
    }
}

pub(super) fn play_cues(surface: &dyn UiSurface, events: &[UiEvent]) {
    for event in events {
        if let UiEvent::SoundRequested { sound_id } = event {
            surface.play_sound(*sound_id);
        }
    }
}
