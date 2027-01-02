//! Shared OIRAMLOOK `AskBox` modal confirmation dialog controller
//! (`/UI/AskBox.xml`), backed by [`UiTree`].

use anyhow::{anyhow, bail};

use super::PreparedDialog;
use crate::openpal5::ui::xml::{Rect, parse_subtree};
use crate::openpal5::ui::{UiEvent, UiPointer, UiSurface, UiTree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskBoxResult {
    Confirm,
    Cancel,
}

/// Controller for OIRAMLOOK's `AskBox` (`Plane` + `LabelInfo` + `ButtonOK` + `ButtonCancel`).
#[derive(Clone)]
pub struct AskBoxDialog {
    tree: UiTree,
    label: u32,
    ok: u32,
    cancel: u32,
}

impl AskBoxDialog {
    pub const PATH: &'static str = "/UI/AskBox.xml";

    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut tree = parse_subtree(bytes, "Plane")?;
        if tree.root().state_visuals.is_none() {
            bail!("AskBox plane has no picture");
        }
        let label = tree
            .find("LabelInfo")
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("AskBox is missing LabelInfo"))?;
        let ok = tree
            .find("ButtonOK")
            .filter(|node| node.state_visuals.is_some())
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("AskBox is missing ButtonOK"))?;
        let cancel = tree
            .find("ButtonCancel")
            .filter(|node| node.state_visuals.is_some())
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("AskBox is missing ButtonCancel"))?;

        if let Some(node) = tree.node_mut(label) {
            node.caption_style.colored_markup = true;
        }
        Ok(Self {
            tree,
            label,
            ok,
            cancel,
        })
    }

    pub fn picture_ids(&self) -> Vec<u32> {
        self.tree.collect_symbol_ids()
    }

    pub fn reset_pointer(&mut self) {
        self.tree.reset_pointer();
    }

    pub(in crate::openpal5) fn prepare(
        &mut self,
        surface: &dyn UiSurface,
        prompt: &str,
        fit: impl Fn(Rect) -> Rect,
        scale: f32,
        input: UiPointer,
    ) -> (PreparedDialog<'_>, Vec<UiEvent>, Option<AskBoxResult>) {
        if let Some(node) = self.tree.node_mut(self.label) {
            node.set_caption(Some(prompt.to_string()));
        }
        let root_rect = fit(self.tree.root().rect);
        let (frame, events) =
            self.tree
                .update_frame(surface, [root_rect.x, root_rect.y], [scale; 2], input, None);
        let result = events.iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if *id == self.ok => Some(AskBoxResult::Confirm),
            UiEvent::Clicked { id, .. } if *id == self.cancel => Some(AskBoxResult::Cancel),
            _ => None,
        });
        (
            PreparedDialog {
                tree: &self.tree,
                frame,
            },
            events,
            result,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ask_box_and_enables_colored_markup_on_label() {
        let xml = r#"
            <Head>
                <Plane Left="400" Top="300" Width="480" Height="220" NormalPic="100">
                    <LabelInfo Left="40" Top="50" Width="400" Height="60" CapFontSize="20"/>
                    <ButtonOK Left="80" Top="140" Width="120" Height="40" NormalPic="101" MouseOnPic="102" MouseDownPic="103" DisablePic="104" DownSound="1001"/>
                    <ButtonCancel Left="280" Top="140" Width="120" Height="40" NormalPic="105" MouseOnPic="106" MouseDownPic="107" DisablePic="108" DownSound="1002"/>
                </Plane>
            </Head>
        "#;
        let dialog = AskBoxDialog::parse(xml.as_bytes()).unwrap();
        let label = dialog.tree.node(dialog.label).unwrap();
        assert!(label.caption_style.colored_markup);
        assert_eq!(label.caption_style.font_size, 20.0);
        let ids = dialog.picture_ids();
        assert!(ids.contains(&99));
        assert!(ids.contains(&100));
        assert!(ids.contains(&104));
    }

    #[test]
    fn rejects_ask_box_missing_buttons() {
        let xml = r#"
            <Head>
                <Plane Left="400" Top="300" Width="480" Height="220" NormalPic="100">
                    <LabelInfo Left="40" Top="50" Width="400" Height="60"/>
                </Plane>
            </Head>
        "#;
        assert!(AskBoxDialog::parse(xml.as_bytes()).is_err());
    }
}
