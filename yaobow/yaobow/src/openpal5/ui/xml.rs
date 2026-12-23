//! Generic OIRAMLOOK XML UI primitives, attribute parsers, and `UiTree` builder
//! for PAL5 / PAL5Q menus and in-game overlays.

use anyhow::{anyhow, bail};
use encoding::{DecoderTrap, Encoding};
use radiance::ui::{
    CaptionStyle, ControlKind, ScrollTextMetrics, StateVisuals, ThumbVisual, UiNode, UiRect,
    UiTree, UiVisual,
};

pub type Rect = UiRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureStates {
    pub normal: u32,
    pub hover: u32,
    pub down: u32,
    pub disabled: u32,
}

impl PictureStates {
    pub fn all(self) -> [u32; 4] {
        [self.normal, self.hover, self.down, self.disabled]
    }

    pub fn to_state_visuals(self) -> StateVisuals {
        StateVisuals::from_symbols(self.normal, self.hover, self.down, self.disabled)
    }

    pub fn from_state_visuals(states: &StateVisuals) -> Option<Self> {
        let normal = states.normal.symbol()?;
        Some(Self {
            normal,
            hover: states.hover.symbol().unwrap_or(normal),
            down: states.pressed.symbol().unwrap_or(normal),
            disabled: states.disabled.symbol().unwrap_or(normal),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scrollbar {
    pub up: PictureStates,
    pub thumb: PictureStates,
    pub down: PictureStates,
    pub end_size: f32,
    pub thumb_size: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListBoxStyle {
    pub highlight: u32,
    pub color: [f32; 4],
    pub hover_color: [f32; 4],
    pub sound: u32,
    pub visible_rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutVariant {
    Standard,
    Widescreen,
}

impl LayoutVariant {
    pub fn for_display(display_width: f32, display_height: f32) -> Self {
        if display_width / display_height >= 1.5 {
            Self::Widescreen
        } else {
            Self::Standard
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Self::Standard => "1280",
            Self::Widescreen => "1440",
        }
    }

    pub fn ui_path(self, stem: &str) -> String {
        format!("/UI/{stem}{}.xml", self.suffix())
    }
}

pub fn decode_gbk_xml(bytes: &[u8], name: &str) -> anyhow::Result<String> {
    encoding::all::GBK
        .decode(bytes, DecoderTrap::Replace)
        .map_err(|_| anyhow!("{name} is not valid GBK"))
}

pub fn argb_color(argb: i32) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    [r, g, b, a].map(|channel| f32::from(channel) / 255.0)
}

pub fn panel_picture_id(id: u32) -> u32 {
    // OIRAMLOOK panel controls address UV entries starting at one.
    id.saturating_sub(1)
}

pub fn panel_pictures(node: &roxmltree::Node, prefix: &str) -> anyhow::Result<PictureStates> {
    let normal = required_u32(node, &format!("{prefix}NormalPic"))?;
    let get = |suffix| {
        panel_picture_id(
            node.attribute(format!("{prefix}{suffix}").as_str())
                .and_then(|value| value.parse().ok())
                .unwrap_or(normal),
        )
    };
    Ok(PictureStates {
        normal: panel_picture_id(normal),
        hover: get("MouseOnPic"),
        down: get("MouseDownPic"),
        disabled: get("DisablePic"),
    })
}

pub fn parse_scrollbar(node: &roxmltree::Node) -> anyhow::Result<Scrollbar> {
    Ok(Scrollbar {
        up: panel_pictures(node, "Btn0")?,
        thumb: panel_pictures(node, "Btn1")?,
        down: panel_pictures(node, "Btn2")?,
        end_size: required_f32(node, "SideSize")?,
        thumb_size: required_f32(node, "MidSize")?,
    })
}

pub fn parse_list_box_style(node: &roxmltree::Node) -> anyhow::Result<ListBoxStyle> {
    let color = |attribute| required_attr::<i32>(node, attribute).map(argb_color);
    Ok(ListBoxStyle {
        highlight: panel_picture_id(required_u32(node, "InBPic")?),
        color: color("NormalCapFontFColor")?,
        hover_color: color("MouseInCapFontFColor")?,
        sound: required_u32(node, "MouseDownSound")?,
        visible_rows: node
            .attribute("ShowPic")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&rows| rows > 0)
            .unwrap_or(5),
    })
}

pub fn local_rect(node: &roxmltree::Node) -> anyhow::Result<Rect> {
    Ok(Rect {
        x: node
            .attribute("Left")
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.0),
        y: node
            .attribute("Top")
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.0),
        width: required_f32(node, "Width")?,
        height: required_f32(node, "Height")?,
    })
}

pub fn required_f32(node: &roxmltree::Node, attribute: &str) -> anyhow::Result<f32> {
    required_attr(node, attribute)
}

pub fn required_u32(node: &roxmltree::Node, attribute: &str) -> anyhow::Result<u32> {
    required_attr(node, attribute)
}

pub fn required_attr<T: std::str::FromStr>(
    node: &roxmltree::Node,
    attribute: &str,
) -> anyhow::Result<T> {
    node.attribute(attribute)
        .ok_or_else(|| anyhow!("{} lacks {attribute}", node.tag_name().name()))
        .and_then(|value| {
            value
                .parse()
                .map_err(|_| anyhow!("invalid {attribute} on {}", node.tag_name().name()))
        })
}

/// Parses an OIRAMLOOK XML document and builds a retained `UiTree` rooted at
/// the first element whose tag equals `tag`.
pub fn parse_subtree(bytes: &[u8], tag: &str) -> anyhow::Result<UiTree> {
    let xml = decode_gbk_xml(bytes, tag)?;
    let doc = roxmltree::Document::parse(&xml)?;
    let root_xml = doc
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == tag)
        .ok_or_else(|| anyhow!("XML lacks <{tag}>"))?;
    from_xml_node(root_xml)
}

/// Builds a retained `UiTree` directly from an already-parsed `roxmltree::Node`.
pub fn from_xml_node(root_xml: roxmltree::Node) -> anyhow::Result<UiTree> {
    let mut next_id = 1u32;
    let root = parse_node(root_xml, &mut next_id)?;
    Ok(UiTree::from_node(root))
}

fn parse_node(node: roxmltree::Node, next_id: &mut u32) -> anyhow::Result<UiNode> {
    let id = *next_id;
    *next_id += 1;
    let name = node.tag_name().name().to_string();
    let rect = local_rect(&node)?;
    if rect.width < 0.0 || rect.height < 0.0 {
        bail!("<{name}> has negative dimensions");
    }

    let down_sound = node
        .attribute("DownSound")
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|&sound| sound != 0);

    let kind = if node.attribute("Type") == Some("8") {
        let sb = parse_scrollbar(&node)?;
        ControlKind::ScrollBar {
            vertical: true,
            min: 0.0,
            max: 0.0,
            value: 0.0,
            step: 1.0,
            page: 1.0,
            up: Some(sb.up.to_state_visuals()),
            down: Some(sb.down.to_state_visuals()),
            end_size: sb.end_size,
            thumb: ThumbVisual::Single(sb.thumb.to_state_visuals()),
            thumb_len: sb.thumb_size,
            click_sound: down_sound,
            active_part: None,
            repeat_timer: 0.0,
            thumb_start: (0.0, 0.0),
            track_pad_start: 0.0,
            track_pad_end: 0.0,
            track_cross: None,
            thumb_cross: None,
        }
    } else if node.attribute("InBPic").is_some()
        && node.attribute("NormalCapFontFColor").is_some()
        && node.attribute("MouseInCapFontFColor").is_some()
        && node.attribute("MouseDownSound").is_some()
    {
        let style = parse_list_box_style(&node)?;
        ControlKind::ListBox {
            items: Vec::new(),
            selected: None,
            row_height: 0.0,
            visible_rows: Some(style.visible_rows),
            row_pitch: None,
            scroll: 0,
            click_sound: (style.sound != 0).then_some(style.sound),
            activate_on_click: true,
            style: radiance::ui::ListBoxStyle {
                selected_bg: UiVisual::Symbol(style.highlight),
                hover_bg: UiVisual::Symbol(style.highlight),
                text_color: style.color,
                hover_text_color: style.hover_color,
                selected_text_color: style.hover_color,
                text_pad_x: 0.0,
            },
        }
    } else if name.starts_with("Button")
        || node.attribute("Type") == Some("1")
        || node.attribute("MouseOnPic").is_some()
    {
        ControlKind::Button {
            hover_sound: None,
            click_sound: down_sound,
            selected: false,
        }
    } else if name.starts_with("Plane") || name.starts_with("Panel") {
        ControlKind::Panel
    } else {
        ControlKind::Static
    };

    let has_picture = node
        .attribute("NormalPic")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0)
        > 0
        || ["MouseOnPic", "MouseDownPic", "DisablePic"]
            .iter()
            .any(|attr| {
                node.attribute(*attr)
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0)
                    > 0
            });
    let state_visuals = (node.attribute("NormalPic").is_some() && has_picture)
        .then(|| panel_pictures(&node, "").map(PictureStates::to_state_visuals))
        .transpose()?;

    let caption = node
        .attribute("CapText")
        .filter(|text| !text.is_empty())
        .map(|text| text.replace("\\n", "\n"));
    let caption_style = CaptionStyle {
        font_size: node
            .attribute("CapFontSize")
            .and_then(|value| value.parse().ok())
            .unwrap_or(16.0),
        centered: node.attribute("ALignH") == Some("1")
            || node
                .attribute("CapPos")
                .and_then(|value| value.parse::<u32>().ok())
                .is_some_and(|pos| pos % 3 == 1),
        vertical_center: false,
        colored_markup: false,
        color: node
            .attribute("NormalCapFontFColor")
            .or_else(|| node.attribute("CapFontFColor"))
            .and_then(|value| value.parse::<i32>().ok())
            .map(argb_color)
            .unwrap_or([1.0, 1.0, 1.0, 1.0]),
    };

    let mut children = Vec::new();
    for child in node.children().filter(|child| child.is_element()) {
        if child.attribute("Width").is_some() && child.attribute("Height").is_some() {
            children.push(parse_node(child, next_id)?);
        }
    }

    let kind = if caption.is_some()
        && children
            .iter()
            .any(|child| matches!(child.kind, ControlKind::ScrollBar { .. }))
    {
        ControlKind::ScrollText {
            scroll: 0.0,
            pending_step: 0.0,
            metrics: ScrollTextMetrics::Natural,
        }
    } else {
        kind
    };

    let mut ui_node = UiNode::new(id, name, rect, kind);
    ui_node.visible = node.attribute("Visible") != Some("0");
    ui_node.enabled = node.attribute("Enabled") != Some("0");
    ui_node.state_visuals = state_visuals;
    ui_node.caption = caption;
    ui_node.caption_style = caption_style;
    ui_node.children = children;
    Ok(ui_node)
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::ui::vertically_centered_caption_geometry;

    const SAMPLE_PLANE_XML: &str = r#"
    <Head><Plane ID="0" Width="1280" Height="1024" Left="0" Top="0">
      <PlaneSLContent ID="0" Left="616" Top="416" Width="635" Height="356">
        <ButtonRow1 Left="0" Top="13" Width="582" Height="78" NormalPic="2529" MouseOnPic="2530">
          <LabelMapName1 Left="332" Top="12" Width="155" Height="26" CapFontSize="20" />
          <LabelNumHigh5 Left="23" Top="24" Width="38" Height="27" NormalPic="2778" Visible="0" />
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
    fn parses_hierarchical_tree_and_supports_path_lookup_and_mutations() {
        let mut tree = parse_subtree(SAMPLE_PLANE_XML.as_bytes(), "PlaneSLContent").unwrap();
        assert_eq!(tree.root().name, "PlaneSLContent");
        assert_eq!(tree.root().children.len(), 2);

        let row = tree.find("ButtonRow1").unwrap();
        assert_eq!(row.rect.y, 13.0);
        let states = row.state_visuals.as_ref().unwrap();
        assert_eq!(states.normal, UiVisual::Symbol(2528));
        assert_eq!(states.hover, UiVisual::Symbol(2529));

        let auto_label = tree.find("ButtonRow1/LabelNumHigh5").unwrap();
        assert!(!auto_label.visible);
        assert_eq!(
            auto_label.state_visuals.as_ref().unwrap().normal,
            UiVisual::Symbol(2777)
        );

        let map_label = tree.find_mut("ButtonRow1/LabelMapName1").unwrap();
        assert_eq!(map_label.caption_style.font_size, 20.0);
        map_label.set_caption(Some("开封".to_string()));
        assert_eq!(
            tree.find("LabelMapName1").unwrap().caption.as_deref(),
            Some("开封")
        );

        let bar = tree.find_mut("ScrollBar").unwrap();
        if let ControlKind::ScrollBar { click_sound, .. } = bar.kind {
            assert_eq!(click_sound, Some(1210));
        } else {
            panic!("expected ScrollBar");
        }
        bar.set_scroll(3.0, 96.0, [1.0, 4.0]);
        assert_eq!(bar.scroll_value(), Some(3.0));
    }

    #[test]
    fn list_box_tracks_viewport_scroll_and_resets_cleanly() {
        let xml = r#"
        <Head><Plane Left="0" Top="0" Width="400" Height="300">
          <ListBoxlLeft Left="10" Top="10" Width="200" Height="200"
            InBPic="100" NormalCapFontFColor="-1" MouseInCapFontFColor="-256"
            MouseDownSound="1001" ItemShowCount="5" CapFontSize="18" />
        </Plane></Head>
        "#;
        let mut tree = parse_subtree(xml.as_bytes(), "Plane").unwrap();
        let list = tree.find_mut("ListBoxlLeft").unwrap();
        list.set_list_items((0..6).map(|i| format!("Track {i}")).collect(), None);
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        assert_eq!(list.list_first_row(), Some(1));
        list.ensure_list_row_visible(0);
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        list.reset_list_scroll();
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        list.set_list_items((0..3).map(|i| format!("Short {i}")).collect(), None);
        assert_eq!(list.list_first_row(), Some(0));
    }

    #[test]
    fn vertically_centered_caption_centers_line_in_framebuffer_pixels() {
        let rect = Rect {
            x: 100.0,
            y: 200.0,
            width: 155.0,
            height: 26.0,
        };
        let (centered, size) = vertically_centered_caption_geometry(rect, 20.0, 1.0, 1.0);
        assert_eq!(size, 20.0);
        assert_eq!(centered.y, 203.0);
        assert_eq!(centered.height, 23.0);
    }
}
