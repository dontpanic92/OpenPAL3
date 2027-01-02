//! Shared OIRAMLOOK difficulty selection dialog controller
//! (`/UI/ModeDlg{1280,1440}.xml`), backed by [`UiTree`].

use anyhow::{anyhow, ensure};

use crate::openpal5::ui::xml::{LayoutVariant, parse_subtree};
use radiance::ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiSurface, UiTree};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Difficulty {
    Easy = 1,
    #[default]
    Normal = 2,
    Hard = 3,
}

const MODES: [(Difficulty, &str); 3] = [
    (Difficulty::Easy, "ButtonEasy"),
    (Difficulty::Normal, "ButtonGeneral"),
    (Difficulty::Hard, "ButtonHard"),
];

/// Controller for OIRAMLOOK's `ModeDlg` difficulty picker (`Plane` > `Label` >
/// `ButtonEasy` / `ButtonGeneral` / `ButtonHard` / `ButtonStart`).
#[derive(Clone)]
pub struct DifficultyDialog {
    tree: UiTree,
    backdrop: UiTree,
    mode_buttons: [(Difficulty, u32); 3],
    start_button: u32,
    selected: Difficulty,
}

impl DifficultyDialog {
    pub fn path(display: [f32; 2]) -> &'static str {
        match LayoutVariant::for_display(display[0], display[1]) {
            LayoutVariant::Standard => "/UI/ModeDlg1280.xml",
            LayoutVariant::Widescreen => "/UI/ModeDlg1440.xml",
        }
    }

    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let tree = parse_subtree(bytes, "Plane")?;
        let canvas = tree.root().rect;
        ensure!(
            canvas.width > 0.0 && canvas.height > 0.0,
            "invalid mode dialog canvas"
        );
        ensure!(
            tree.find("Label")
                .and_then(|node| node.state_visuals.as_ref())
                .is_some(),
            "missing mode dialog panel"
        );

        let mut mode_ids = Vec::with_capacity(MODES.len());
        for (mode, name) in MODES {
            let id = tree
                .find(&format!("Label/{name}"))
                .filter(|node| node.state_visuals.is_some())
                .map(|node| node.id)
                .ok_or_else(|| anyhow!("missing mode dialog button {name}"))?;
            mode_ids.push((mode, id));
        }
        let mode_buttons: [(Difficulty, u32); 3] = mode_ids
            .try_into()
            .map_err(|_| anyhow!("missing mode dialog buttons"))?;
        let start_button = tree
            .find("Label/ButtonStart")
            .filter(|node| node.state_visuals.is_some())
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("missing mode dialog button ButtonStart"))?;

        let mut backdrop = UiNode::new(
            0,
            "Difficulty backdrop",
            UiRect::default(),
            ControlKind::Static,
        );
        backdrop.custom_paint = true;
        let mut dialog = Self {
            tree,
            backdrop: UiTree::from_roots(vec![backdrop]),
            mode_buttons,
            start_button,
            selected: Difficulty::default(),
        };
        dialog.sync_selection();
        Ok(dialog)
    }

    pub fn selected(&self) -> Difficulty {
        self.selected
    }

    fn sync_selection(&mut self) {
        for (mode, id) in self.mode_buttons {
            if let Some(node) = self.tree.node_mut(id) {
                node.set_enabled(mode != self.selected);
            }
        }
    }

    pub(in crate::openpal5) fn picture_ids(&self) -> Vec<u32> {
        self.tree.collect_symbol_ids()
    }

    pub(in crate::openpal5) fn present(
        &mut self,
        surface: &dyn UiSurface,
        display: [f32; 2],
        input: UiPointer,
    ) -> Vec<UiEvent> {
        let root_rect = self.tree.root().rect;
        let scale = (display[0] / root_rect.width).min(display[1] / root_rect.height);
        let origin = [
            (display[0] - root_rect.width * scale) * 0.5,
            (display[1] - root_rect.height * scale) * 0.5,
        ];
        let (frame, events) = self
            .tree
            .update_frame(surface, origin, [scale; 2], input, None);
        self.backdrop.roots_mut()[0].rect = UiRect::new(0., 0., display[0], display[1]);
        let backdrop = self.backdrop.artwork_frame([0.; 2], 1., None, None);
        self.backdrop
            .paint_frame_scoped(surface, &backdrop, &|scope, _| {
                scope.fill_rect(scope.local_bounds(), [0., 0., 0., 1.], 0.);
            });
        self.tree.paint_frame(surface, &frame);
        events
    }

    pub(in crate::openpal5) fn settle(&mut self, events: Vec<UiEvent>) -> Option<Difficulty> {
        for event in events {
            let UiEvent::Clicked { id, .. } = event else {
                continue;
            };
            if id == self.start_button {
                return Some(self.selected);
            }
            if let Some((mode, _)) = self.mode_buttons.iter().find(|(_, btn)| *btn == id) {
                self.selected = *mode;
                self.sync_selection();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_ui_acceptance_pal5_difficulty_rebinds_moved_controls_after_presentation() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let xml = r#"
            <Head>
                <Plane Left="0" Top="0" Width="1280" Height="1024" NormalPic="0">
                    <Label Left="300" Top="200" Width="680" Height="500" NormalPic="500">
                        <ButtonEasy Left="50" Top="100" Width="150" Height="60" NormalPic="501" MouseOnPic="502" MouseDownPic="503" DisablePic="504" DownSound="1001"/>
                        <ButtonGeneral Left="250" Top="100" Width="150" Height="60" NormalPic="505" MouseOnPic="506" MouseDownPic="507" DisablePic="508" DownSound="1001"/>
                        <ButtonHard Left="450" Top="100" Width="150" Height="60" NormalPic="509" MouseOnPic="510" MouseDownPic="511" DisablePic="512" DownSound="1001"/>
                        <ButtonStart Left="250" Top="350" Width="180" Height="60" NormalPic="513" MouseOnPic="514" MouseDownPic="515" DisablePic="516" DownSound="1002"/>
                    </Label>
                </Plane>
            </Head>
        "#;
        let mut dialog = DifficultyDialog::parse(xml.as_bytes()).unwrap();
        assert_eq!(dialog.selected(), Difficulty::Normal);
        assert!(dialog.tree.root().state_visuals.is_none());
        assert!(dialog.tree.find("Label/ButtonEasy").unwrap().enabled);
        assert!(!dialog.tree.find("Label/ButtonGeneral").unwrap().enabled);
        assert!(dialog.tree.find("Label/ButtonHard").unwrap().enabled);
        assert!(dialog.tree.find("Label/ButtonStart").unwrap().enabled);
        dialog
            .tree
            .node_mut(dialog.mode_buttons[2].1)
            .unwrap()
            .rect
            .y += 100.;
        let (recording, surface) = RecordingUiHost::create();
        let display = [1280., 1024.];
        let click = |dialog: &mut DifficultyDialog, pos| {
            let events = dialog.present(&surface, display, UiPointer::new(pos, true, true));
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, UiEvent::Clicked { .. }))
            );
            recording.calls.borrow_mut().clear();
            dialog.present(&surface, display, UiPointer::new(pos, false, false))
        };
        let events = click(&mut dialog, [760., 310.]);
        assert_eq!(dialog.settle(events), None);
        assert_eq!(dialog.selected(), Difficulty::Normal);

        let events = click(&mut dialog, [760., 410.]);
        assert_eq!(dialog.selected(), Difficulty::Normal);
        assert!(matches!(
            recording.calls.borrow().first(),
            Some(UiCall::FillRect { .. })
        ));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, UiEvent::SoundRequested { sound_id: 1001 }))
        );
        assert_eq!(dialog.settle(events), None);
        assert_eq!(dialog.selected(), Difficulty::Hard);
        assert!(!dialog.tree.find("Label/ButtonHard").unwrap().enabled);
        let events = click(&mut dialog, [560., 560.]);
        assert_eq!(dialog.settle(events), Some(Difficulty::Hard));
    }
}
