//! Shared OIRAMLOOK `AskBox` modal confirmation dialog controller
//! (`/UI/AskBox.xml`), backed by [`UiTree`].

use anyhow::{anyhow, bail};

use crate::openpal5::ui::UiCanvas;
use crate::openpal5::ui::tree::{UiEvent, UiNodeId, UiTarget, UiTree};
use crate::openpal5::ui::widgets::Pointer;
use crate::openpal5::ui::xml::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskBoxResult {
    Confirm,
    Cancel,
}

/// Controller for OIRAMLOOK's `AskBox` (`Plane` + `LabelInfo` + `ButtonOK` + `ButtonCancel`).
#[derive(Clone)]
pub struct AskBoxDialog {
    tree: UiTree,
    label: UiNodeId,
    ok: UiNodeId,
    cancel: UiNodeId,
}

impl AskBoxDialog {
    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut tree = UiTree::parse_subtree(bytes, "Plane")?;
        if tree.root().pictures.is_none() {
            bail!("AskBox plane has no picture");
        }
        let label = tree
            .find("LabelInfo")
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("AskBox is missing LabelInfo"))?;
        let ok = tree
            .find("ButtonOK")
            .filter(|node| node.pictures.is_some())
            .map(|node| node.id)
            .ok_or_else(|| anyhow!("AskBox is missing ButtonOK"))?;
        let cancel = tree
            .find("ButtonCancel")
            .filter(|node| node.pictures.is_some())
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
        self.tree.picture_ids()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render<T: Copy + PartialEq>(
        &mut self,
        canvas: &UiCanvas,
        prompt: &str,
        fit: impl Fn(Rect) -> Rect,
        scale: f32,
        pointer: &mut Pointer<T>,
        map_target: impl Fn(UiTarget) -> T + Copy,
        is_scrollbar_target: impl Fn(T) -> bool + Copy,
    ) -> Option<AskBoxResult> {
        if let Some(node) = self.tree.node_mut(self.label) {
            node.set_caption(Some(prompt.to_string()));
        }
        let root_rect = fit(self.tree.root().local_rect);
        let events = self.tree.render_with_pointer(
            canvas,
            [root_rect.x, root_rect.y],
            scale,
            pointer,
            map_target,
            is_scrollbar_target,
        );
        events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if id == self.ok => Some(AskBoxResult::Confirm),
            UiEvent::Clicked { id, .. } if id == self.cancel => Some(AskBoxResult::Cancel),
            _ => None,
        })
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
