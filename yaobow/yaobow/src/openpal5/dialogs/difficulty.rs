//! Shared OIRAMLOOK difficulty selection dialog controller
//! (`/UI/ModeDlg{1280,1440}.xml`), backed by [`UiTree`].

use anyhow::{anyhow, ensure};

use crate::openpal5::ui::UiCanvas;
use crate::openpal5::ui::tree::{UiEvent, UiNodeId, UiTarget, UiTree};
use crate::openpal5::ui::widgets::Pointer;
use crate::openpal5::ui::xml::LayoutVariant;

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
    mode_buttons: [(Difficulty, UiNodeId); 3],
    start_button: UiNodeId,
    selected: Difficulty,
    pressed: Option<UiTarget>,
}

impl DifficultyDialog {
    pub fn path(display: [f32; 2]) -> &'static str {
        match LayoutVariant::for_display(display[0], display[1]) {
            LayoutVariant::Standard => "/UI/ModeDlg1280.xml",
            LayoutVariant::Widescreen => "/UI/ModeDlg1440.xml",
        }
    }

    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let tree = UiTree::parse_subtree(bytes, "Plane")?;
        let canvas = tree.root().local_rect;
        ensure!(
            canvas.width > 0.0 && canvas.height > 0.0,
            "invalid mode dialog canvas"
        );
        ensure!(
            tree.find("Label").and_then(|node| node.pictures).is_some(),
            "missing mode dialog panel"
        );

        let mut mode_ids = Vec::with_capacity(MODES.len());
        for (mode, name) in MODES {
            let id = tree
                .find(&format!("Label/{name}"))
                .filter(|node| node.pictures.is_some())
                .map(|node| node.id)
                .ok_or_else(|| anyhow!("missing mode dialog button {name}"))?;
            mode_ids.push((mode, id));
        }
        let mode_buttons: [(Difficulty, UiNodeId); 3] = mode_ids
            .try_into()
            .map_err(|_| anyhow!("missing mode dialog buttons"))?;
        let start_button = tree
            .find("Label/ButtonStart")
            .filter(|node| node.pictures.is_some())
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("missing mode dialog button ButtonStart"))?;

        let mut dialog = Self {
            tree,
            mode_buttons,
            start_button,
            selected: Difficulty::default(),
            pressed: None,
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

    pub fn render(
        &mut self,
        canvas: &UiCanvas,
        display: [f32; 2],
        mouse_pos: [f32; 2],
        left_down: bool,
        left_clicked: bool,
    ) -> Option<Difficulty> {
        let root_rect = self.tree.root().local_rect;
        let scale = (display[0] / root_rect.width).min(display[1] / root_rect.height);
        let origin = [
            (display[0] - root_rect.width * scale) * 0.5,
            (display[1] - root_rect.height * scale) * 0.5,
        ];
        self.sync_selection();

        let mut pointer = Pointer {
            x: mouse_pos[0],
            y: mouse_pos[1],
            down: left_down,
            clicked: left_clicked,
            pressed: self.pressed,
            activated: None,
        };
        let events = self.tree.render_with_pointer(
            canvas,
            origin,
            scale,
            &mut pointer,
            |target| target,
            |target| matches!(target, UiTarget::Scroll(_, _)),
        );
        self.pressed = if pointer.down { pointer.pressed } else { None };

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
    fn parses_mode_dialog_and_disables_default_selected_button() {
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
        let dialog = DifficultyDialog::parse(xml.as_bytes()).unwrap();
        assert_eq!(dialog.selected(), Difficulty::Normal);
        assert!(dialog.tree.root().pictures.is_none());
        assert!(dialog.tree.find("Label/ButtonEasy").unwrap().enabled);
        assert!(!dialog.tree.find("Label/ButtonGeneral").unwrap().enabled);
        assert!(dialog.tree.find("Label/ButtonHard").unwrap().enabled);
        assert!(dialog.tree.find("Label/ButtonStart").unwrap().enabled);
    }
}
