//! Shared PAL5/PAL5Q title picker driven by the `PlaneSLContent` subtree
//! of the native `OptionDlg{1280,1440}.xml` Save/Load layouts.
//!
//! All layout, hit-testing, scrollbar interaction, and drawing are handled
//! generically by [`UiTree`]; this controller only mutates named controls and
//! translates [`UiEvent::Clicked`] into slot selections.

use anyhow::{anyhow, bail};
use radiance::ui::UiBoundList;

use super::PreparedDialog;
use crate::openpal5::ui::xml::{LayoutVariant, PictureStates, Rect, parse_subtree};
use crate::openpal5::ui::{ControlKind, UiEvent, UiPointer, UiSurface, UiTree};

/// View data for a single occupied save slot rendered in `PlaneSLContent`.
pub struct SaveCardEntry<'a> {
    pub slot: i32,
    pub summary: &'a str,
    pub play_time_seconds: Option<f32>,
    pub portraits: [Option<u32>; 4],
    pub thumbnail_com_id: Option<i32>,
}

#[derive(Clone)]
struct RowBindings {
    button: u32,
    normal_pictures: PictureStates,
    portraits: [u32; 4],
    map_name: u32,
    play_time: u32,
    thumbnail: u32,
    digit_high: u32,
    digit_low: u32,
    auto_label: Option<u32>,
}

/// Controller for OIRAMLOOK's `PlaneSLContent` Save/Load card list.
#[derive(Clone)]
pub struct SaveLoadDialog {
    tree: UiTree,
    bound_rows: UiBoundList,
    rows: Vec<RowBindings>,
    scrollbar: u32,
    auto_pictures: PictureStates,
    digit_zero_picture: u32,
}

impl SaveLoadDialog {
    pub fn path(variant: LayoutVariant) -> &'static str {
        match variant {
            LayoutVariant::Standard => "/UI/OptionDlg1280.xml",
            LayoutVariant::Widescreen => "/UI/OptionDlg1440.xml",
        }
    }

    /// Parses `PlaneSLContent` from `/UI/OptionDlg{1280,1440}.xml` into a
    /// generic [`UiTree`] and binds its named controls.
    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut tree = parse_subtree(bytes, "PlaneSLContent")?;

        let mut row_indices: Vec<(usize, u32)> = tree
            .root()
            .children
            .iter()
            .filter_map(|child| {
                let index = child
                    .name
                    .strip_prefix("ButtonRow")?
                    .parse::<usize>()
                    .ok()?;
                Some((index, child.id))
            })
            .collect();
        row_indices.sort_by_key(|(index, _)| *index);
        if row_indices.is_empty() {
            bail!("PlaneSLContent has no ButtonRow controls");
        }

        let mut rows = Vec::with_capacity(row_indices.len());
        let mut digit_zero = None;
        let mut has_auto_label = false;

        for (index, button_id) in row_indices {
            let row_name = format!("ButtonRow{index}");
            let normal_pictures = tree
                .node(button_id)
                .and_then(|node| node.state_visuals.as_ref())
                .and_then(PictureStates::from_state_visuals)
                .ok_or_else(|| anyhow!("{row_name} lacks NormalPic"))?;
            // Preserve retail hover art while the pointer is held down on a card.
            let normal_pictures = PictureStates {
                down: normal_pictures.hover,
                ..normal_pictures
            };

            let child_id = |name: String| -> anyhow::Result<u32> {
                tree.find(&format!("{row_name}/{name}"))
                    .map(|node| node.id)
                    .ok_or_else(|| anyhow!("{row_name} lacks {name}"))
            };

            let portraits = [
                child_id(format!("LabelCh{index}1"))?,
                child_id(format!("LabelCh{index}2"))?,
                child_id(format!("LabelCh{index}3"))?,
                child_id(format!("LabelCh{index}4"))?,
            ];
            let map_name = child_id(format!("LabelMapName{index}"))?;
            let play_time = child_id(format!("LabelTime{index}"))?;
            let thumbnail = child_id(format!("LabelScreen{index}"))?;
            let digit_high = child_id(format!("LabelNumHigh{index}"))?;
            let digit_low = child_id(format!("LabelNumLow{index}"))?;
            let auto_label = tree
                .find(&format!("{row_name}/LabelNumHigh5"))
                .map(|node| node.id);

            if auto_label.is_some() {
                has_auto_label = true;
            }
            if digit_zero.is_none()
                && let Some(pic) = tree
                    .node(digit_high)
                    .and_then(|node| node.state_visuals.as_ref())
                    .and_then(PictureStates::from_state_visuals)
                    .map(|pics| pics.normal)
            {
                // Retail authors LabelNumHigh* with digit '1' (2532 -> UV 2531); digit '0' is one before it.
                digit_zero = Some(pic.saturating_sub(1));
            }

            // Configure single-line vertical centering and white text on card labels once.
            for label_id in [map_name, play_time] {
                if let Some(node) = tree.node_mut(label_id) {
                    node.caption_style.vertical_center = true;
                    node.caption_style.color = [1.0; 4];
                }
            }

            rows.push(RowBindings {
                button: button_id,
                normal_pictures,
                portraits,
                map_name,
                play_time,
                thumbnail,
                digit_high,
                digit_low,
                auto_label,
            });
        }

        if !has_auto_label {
            bail!("PlaneSLContent lacks LabelNumHigh5");
        }
        let digit_zero_picture =
            digit_zero.ok_or_else(|| anyhow!("PlaneSLContent lacks LabelNumHigh NormalPic"))?;
        let scrollbar = tree
            .root()
            .children
            .iter()
            .find(|child| matches!(child.kind, ControlKind::ScrollBar { .. }))
            .map(|child| child.id)
            .ok_or_else(|| anyhow!("PlaneSLContent lacks ScrollBar"))?;

        let first_normal = rows[0].normal_pictures.normal;
        let auto_normal = first_normal.saturating_sub(2);
        let auto_hover = first_normal.saturating_sub(1);
        let auto_pictures = PictureStates {
            normal: auto_normal,
            hover: auto_hover,
            down: auto_hover,
            disabled: auto_normal,
        };

        Ok(Self {
            tree,
            bound_rows: UiBoundList::new(rows.iter().map(|row| row.button)),
            rows,
            scrollbar,
            auto_pictures,
            digit_zero_picture,
        })
    }

    /// Returns all atlas picture IDs needed by this dialog, including dynamic
    /// auto-save card art and 0–9 slot digit sprites.
    pub fn picture_ids(&self) -> Vec<u32> {
        let mut ids = self.tree.collect_symbol_ids();
        ids.extend(self.auto_pictures.all());
        ids.extend(self.digit_zero_picture..self.digit_zero_picture + 10);
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Updates the retained [`UiTree`] controls to reflect `entries` and the
    /// current scroll position (applying any discrete `controller_step`).
    fn sync(&mut self, entries: &[SaveCardEntry<'_>], controller_step: i32) {
        let len = (last_slot(entries) + 1) as usize;
        let max = self.bound_rows.max_first(len) as f32;
        let current = self
            .tree
            .node(self.scrollbar)
            .and_then(|node| node.scroll_value())
            .unwrap_or(0.0);
        let next_scroll = (current + controller_step as f32).clamp(0.0, max);
        if let Some(bar) = self.tree.node_mut(self.scrollbar) {
            bar.set_scroll(next_scroll, max, [1.0, self.bound_rows.capacity() as f32]);
        }

        self.bound_rows
            .bind(&mut self.tree, next_scroll as usize, len, |tree, bound| {
                tree.set_visible(bound.control, bound.item.is_some());
                let slot = i32::try_from(bound.item?).expect("slot range fits in i32");
                let row = &self.rows[bound.index];
                let entry = entries.iter().find(|entry| entry.slot == slot);
                let card_pictures = if slot == 0 {
                    self.auto_pictures
                } else {
                    row.normal_pictures
                };

                if let Some(button) = tree.node_mut(bound.control) {
                    button.state_visuals = Some(card_pictures.to_state_visuals());
                    button.set_enabled(true);
                    if let ControlKind::Button { click_sound, .. } = &mut button.kind {
                        *click_sound = None;
                    }
                }

                if let Some(auto_id) = row.auto_label
                    && let Some(auto_node) = tree.node_mut(auto_id)
                {
                    auto_node.set_visible(slot == 0);
                }

                let digits = format!("{slot:02}");
                for (digit_id, byte) in [row.digit_high, row.digit_low]
                    .into_iter()
                    .zip(digits.bytes())
                {
                    if let Some(digit_node) = tree.node_mut(digit_id) {
                        digit_node.set_visible(slot != 0);
                        if slot != 0 {
                            let pic = self.digit_zero_picture + u32::from(byte - b'0');
                            digit_node.state_visuals = Some(
                                PictureStates {
                                    normal: pic,
                                    hover: pic,
                                    down: pic,
                                    disabled: pic,
                                }
                                .to_state_visuals(),
                            );
                        }
                    }
                }

                for (index, &portrait_id) in row.portraits.iter().enumerate() {
                    if let Some(portrait_node) = tree.node_mut(portrait_id) {
                        let pic = entry.and_then(|e| e.portraits[index]);
                        portrait_node.set_visible(pic.is_some());
                        portrait_node.state_visuals = pic.map(|p| {
                            PictureStates {
                                normal: p,
                                hover: p,
                                down: p,
                                disabled: p,
                            }
                            .to_state_visuals()
                        });
                    }
                }

                if let Some(map_node) = tree.node_mut(row.map_name) {
                    map_node.set_caption(entry.map(|e| e.summary.to_string()));
                }
                if let Some(time_node) = tree.node_mut(row.play_time) {
                    time_node.set_caption(entry.and_then(|e| play_time_label(e.play_time_seconds)));
                }
                if let Some(thumb_node) = tree.node_mut(row.thumbnail) {
                    thumb_node.set_texture(entry.and_then(|e| e.thumbnail_com_id));
                }
                entry.map(|entry| entry.slot as u64)
            });
    }

    /// Binds the outgoing cards and resolves input once, without painting.
    pub(in crate::openpal5) fn prepare(
        &mut self,
        surface: &dyn UiSurface,
        rect: Rect,
        entries: &[SaveCardEntry<'_>],
        scale: f32,
        input: UiPointer,
        controller_step: i32,
    ) -> (PreparedDialog<'_>, Vec<UiEvent>, Option<i32>) {
        self.sync(entries, controller_step);
        let (frame, events) =
            self.tree
                .update_frame(surface, [rect.x, rect.y], [scale; 2], input, None);

        let activated_slot = events.iter().find_map(|event| match event {
            // Resolve the card bound for this frame, not the updated scrollbar.
            UiEvent::Clicked { id, .. } => self
                .bound_rows
                .binding(&self.tree, *id)
                .and_then(|slot| i32::try_from(slot).ok()),
            _ => None,
        });
        (
            PreparedDialog {
                tree: &self.tree,
                frame,
            },
            events,
            activated_slot,
        )
    }

    #[cfg(test)]
    fn render(
        &mut self,
        surface: &dyn UiSurface,
        rect: Rect,
        entries: &[SaveCardEntry<'_>],
        scale: f32,
        input: UiPointer,
        controller_step: i32,
    ) -> Option<i32> {
        let (frame, events, slot) =
            self.prepare(surface, rect, entries, scale, input, controller_step);
        frame.present(surface, &mut None, (2, "Save slots", false));
        super::play_cues(surface, &events);
        slot
    }
}

fn last_slot(entries: &[SaveCardEntry<'_>]) -> i32 {
    // The title previously exposed slot 100; keep it reachable if it exists.
    if entries.iter().any(|entry| entry.slot == 100) {
        100
    } else {
        99
    }
}

fn play_time_label(seconds: Option<f32>) -> Option<String> {
    let seconds = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0)? as u64;
    Some(format!(
        "{:02} : {:02} : {:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    ))
}

#[cfg(test)]
pub(in crate::openpal5) use tests::SAMPLE_SL_XML;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal5::ui::{UiNode, UiVisual};
    use radiance::ui::UiLayeredPointer;
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;

    pub(in crate::openpal5) const SAMPLE_SL_XML: &str = r#"
    <Head><Plane ID="0" Width="1280" Height="1024" Left="0" Top="0">
      <PlaneSLContent ID="0" Left="616" Top="416" Width="635" Height="356">
        <ButtonRow1 Left="0" Top="13" Width="582" Height="78" NormalPic="2529" MouseOnPic="2530">
          <LabelCh11 Left="67" Top="7" Width="50" Height="60" />
          <LabelCh12 Left="129" Top="7" Width="50" Height="60" />
          <LabelCh13 Left="191" Top="7" Width="50" Height="60" />
          <LabelCh14 Left="253" Top="7" Width="50" Height="60" />
          <LabelMapName1 Left="332" Top="12" Width="155" Height="26" CapFontSize="20" />
          <LabelTime1 Left="332" Top="39" Width="150" Height="26" CapFontSize="20" />
          <LabelScreen1 Left="489" Top="10" Width="80" Height="60" />
          <LabelNumHigh1 Left="23" Top="24" Width="15" Height="27" NormalPic="2532" />
          <LabelNumLow1 Left="39" Top="24" Width="15" Height="27" NormalPic="2533" />
          <LabelNumHigh5 Left="23" Top="24" Width="38" Height="27" NormalPic="2778" />
        </ButtonRow1>
        <ScrollBar Left="599" Top="10" Width="30" Height="337" Type="8"
          Btn0NormalPic="2316" Btn0MouseOnPic="2317" Btn0MouseDownPic="2318" Btn0DisablePic="2319"
          Btn1NormalPic="2324" Btn1MouseOnPic="2325" Btn1MouseDownPic="2326" Btn1DisablePic="2327"
          Btn2NormalPic="2320" Btn2MouseOnPic="2321" Btn2MouseDownPic="2322" Btn2DisablePic="2323"
          SideSize="30" MidSize="30" DownSound="1210" />
      </PlaneSLContent>
    </Plane></Head>
    "#;

    #[test]
    fn embedded_picker_and_overlapping_panel_do_not_share_a_click() {
        let (_, surface) = RecordingUiHost::create();
        let mut picker = SaveLoadDialog::parse(SAMPLE_SL_XML.as_bytes()).unwrap();
        let mut panel = UiTree::from_roots(vec![UiNode::new(
            1,
            "PanelButton",
            Rect::new(0., 0., 800., 400.),
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        )]);
        let entries = [SaveCardEntry {
            slot: 0,
            summary: "Occupied",
            play_time_seconds: None,
            portraits: [None; 4],
            thumbnail_com_id: None,
        }];
        let rect = Rect::new(100., 0., 635., 356.);
        let mut ownership = UiLayeredPointer::default();
        let mut frame = |pointer: UiPointer| {
            let (background, foreground) = ownership.route(pointer, pointer.over(rect));
            let clicked = panel
                .render(&surface, [0., 0.], 1., background)
                .into_iter()
                .any(|event| matches!(event, UiEvent::Clicked { id: 1, .. }));
            let slot = picker.render(&surface, rect, &entries, 1., foreground, 0);
            (clicked, slot)
        };
        let card = [110., 30.];
        let panel_only = [50., 30.];

        assert_eq!(frame(UiPointer::new(card, true, true)), (false, None));
        assert_eq!(frame(UiPointer::new(card, false, false)), (false, Some(0)));

        assert_eq!(frame(UiPointer::new(panel_only, true, true)), (false, None));
        assert_eq!(frame(UiPointer::new(card, true, false)), (false, None));
        assert_eq!(frame(UiPointer::new(card, false, false)), (true, None));

        assert_eq!(frame(UiPointer::new(card, true, true)), (false, None));
        assert_eq!(
            frame(UiPointer::new(panel_only, false, false)),
            (false, None)
        );
    }

    #[test]
    fn card_release_cannot_activate_a_slot_rebound_by_scrolling() {
        let (_, surface) = RecordingUiHost::create();
        let mut dialog = SaveLoadDialog::parse(SAMPLE_SL_XML.as_bytes()).unwrap();
        let entries = [0, 1].map(|slot| SaveCardEntry {
            slot,
            summary: "Occupied",
            play_time_seconds: None,
            portraits: [None; 4],
            thumbnail_com_id: None,
        });
        let rect = Rect::new(0.0, 0.0, 635.0, 356.0);
        let press = UiPointer::new([10.0, 30.0], true, true);
        let release = UiPointer::new([10.0, 30.0], false, false);
        let mut frame = |pointer, step| dialog.render(&surface, rect, &entries, 1.0, pointer, step);

        assert_eq!(frame(press, 0), None);
        assert_eq!(frame(release, 0), Some(0));
        assert_eq!(frame(press, 0), None);
        assert_eq!(frame(release, 1), None); // The controller scrolls on the release frame.
        assert_eq!(frame(press, 0), None);
        assert_eq!(frame(release, 0), Some(1));

        let wheel = UiPointer {
            wheel: -1.0,
            ..UiPointer::new([610.0, 100.0], false, false)
        };
        assert_eq!(frame(wheel, 0), None);
        assert_eq!(frame(press, 0), None); // The wheel brought an empty slot into view.
        assert_eq!(frame(release, 0), None);
        assert_eq!(frame(press, 0), None);
        assert_eq!(frame(release, -1), None); // An empty press cannot activate a new occupied slot.
    }

    #[test]
    fn sync_binds_auto_slot_and_normal_slot_properties_onto_ui_tree() {
        let mut dialog = SaveLoadDialog::parse(SAMPLE_SL_XML.as_bytes()).unwrap();
        let entries = [
            SaveCardEntry {
                slot: 0,
                summary: "明州",
                play_time_seconds: Some(3661.0),
                portraits: [Some(101), None, None, None],
                thumbnail_com_id: Some(42),
            },
            SaveCardEntry {
                slot: 1,
                summary: "碧溪村",
                play_time_seconds: Some(7200.0),
                portraits: [Some(101), Some(102), None, None],
                thumbnail_com_id: None,
            },
        ];

        // Slot 0: auto-save art & LabelNumHigh5 visible, digit labels hidden.
        dialog.sync(&entries, 0);
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1")
                .unwrap()
                .state_visuals
                .as_ref()
                .unwrap()
                .normal,
            UiVisual::Symbol(2526)
        );
        assert!(
            dialog
                .tree
                .find("ButtonRow1/LabelNumHigh5")
                .unwrap()
                .visible
        );
        assert!(
            !dialog
                .tree
                .find("ButtonRow1/LabelNumHigh1")
                .unwrap()
                .visible
        );
        assert!(!dialog.tree.find("ButtonRow1/LabelNumLow1").unwrap().visible);
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1/LabelMapName1")
                .unwrap()
                .caption
                .as_deref(),
            Some("明州")
        );
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1/LabelTime1")
                .unwrap()
                .caption
                .as_deref(),
            Some("01 : 01 : 01")
        );
        assert_eq!(
            dialog.tree.find("ButtonRow1/LabelScreen1").unwrap().texture,
            Some(42)
        );
        assert!(dialog.tree.find("ButtonRow1/LabelCh11").unwrap().visible);
        assert!(!dialog.tree.find("ButtonRow1/LabelCh12").unwrap().visible);

        // Scroll to slot 1: normal art, LabelNumHigh5 hidden, digits '0' & '1' visible.
        dialog.sync(&entries, 1);
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1")
                .unwrap()
                .state_visuals
                .as_ref()
                .unwrap()
                .normal,
            UiVisual::Symbol(2528)
        );
        assert!(
            !dialog
                .tree
                .find("ButtonRow1/LabelNumHigh5")
                .unwrap()
                .visible
        );
        assert!(
            dialog
                .tree
                .find("ButtonRow1/LabelNumHigh1")
                .unwrap()
                .visible
        );
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1/LabelNumHigh1")
                .unwrap()
                .state_visuals
                .as_ref()
                .unwrap()
                .normal,
            UiVisual::Symbol(2530)
        );
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1/LabelNumLow1")
                .unwrap()
                .state_visuals
                .as_ref()
                .unwrap()
                .normal,
            UiVisual::Symbol(2531)
        );
        assert_eq!(
            dialog
                .tree
                .find("ButtonRow1/LabelMapName1")
                .unwrap()
                .caption
                .as_deref(),
            Some("碧溪村")
        );
    }

    #[test]
    fn prequel_save_viewport_stops_at_99_unless_slot_100_exists() {
        let (_, surface) = RecordingUiHost::create();
        let mut picker = SaveLoadDialog::parse(SAMPLE_SL_XML.as_bytes()).unwrap();
        let entries = [99, 100].map(|slot| SaveCardEntry {
            slot,
            summary: "",
            play_time_seconds: None,
            portraits: [None; 4],
            thumbnail_com_id: None,
        });
        let rect = Rect::new(0., 0., 635., 356.);
        let press = UiPointer::new([10., 30.], true, true);
        let release = UiPointer::new([10., 30.], false, false);
        for (len, slot) in [(1, 99), (2, 100), (1, 99)] {
            let entries = &entries[..len];
            assert_eq!(picker.render(&surface, rect, entries, 1., press, 200), None);
            assert_eq!(
                picker.render(&surface, rect, entries, 1., release, 0),
                Some(slot)
            );
        }
    }

    #[test]
    fn saved_play_time_uses_whole_seconds_without_wrapping_hours() {
        assert_eq!(play_time_label(Some(0.0)).as_deref(), Some("00 : 00 : 00"));
        assert_eq!(
            play_time_label(Some(100.0 * 3600.0 + 59.0 * 60.0 + 9.9)).as_deref(),
            Some("100 : 59 : 09")
        );
        assert_eq!(play_time_label(Some(-1.0)), None);
        assert_eq!(play_time_label(None), None);
    }
}
