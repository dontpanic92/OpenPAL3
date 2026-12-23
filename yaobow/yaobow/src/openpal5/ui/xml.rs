//! Generic OIRAMLOOK XML UI primitives, panel/control tree parsers, and
//! shared dialog-section parsers for PAL5 / PAL5Q menus and in-game overlays.

use anyhow::{anyhow, bail};
use encoding::{DecoderTrap, Encoding};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    pub fn scaled(self, scale: f32, offset_x: f32, offset_y: f32) -> Self {
        Self {
            x: offset_x + self.x * scale,
            y: offset_y + self.y * scale,
            width: self.width * scale,
            height: self.height * scale,
        }
    }
}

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

/// Generic OIRAMLOOK control parsed from a dialog XML plane.
#[derive(Debug, Clone, PartialEq)]
pub struct UiControl {
    pub name: String,
    pub rect: Rect,
    pub pictures: Option<PictureStates>,
    pub enabled: bool,
    pub visible: bool,
    pub down_sound: u32,
    pub text: Option<String>,
    pub text_size: f32,
    pub text_centered: bool,
    pub text_color: Option<[f32; 4]>,
    pub scrollbar: Option<Scrollbar>,
    pub list_box: Option<ListBoxStyle>,
}

/// Generic OIRAMLOOK dialog plane parsed from XML.
#[derive(Debug, Clone, PartialEq)]
pub struct UiPanel {
    pub rect: Rect,
    pub picture: u32,
    pub controls: Vec<UiControl>,
}

impl UiPanel {
    pub fn picture_ids(&self) -> impl Iterator<Item = u32> + '_ {
        std::iter::once(self.picture).chain(self.controls.iter().flat_map(|control| {
            control
                .pictures
                .into_iter()
                .flat_map(PictureStates::all)
                .chain(control.scrollbar.into_iter().flat_map(|bar| {
                    [bar.up, bar.thumb, bar.down]
                        .into_iter()
                        .flat_map(PictureStates::all)
                }))
                .chain(control.list_box.map(|style| style.highlight))
        }))
    }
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

/// Parses a generic OIRAMLOOK dialog plane and all of its descendant controls.
pub fn parse_ui_panel(node: roxmltree::Node, root: &roxmltree::Node) -> anyhow::Result<UiPanel> {
    let controls = node
        .descendants()
        .filter(|child| child != &node && child.is_element())
        .filter(|child| child.attribute("Width").is_some() && child.attribute("Height").is_some())
        .map(|child| {
            let scrollbar = if child.attribute("Type") == Some("8") {
                Some(parse_scrollbar(&child)?)
            } else {
                None
            };
            let list_box = if child.attribute("InBPic").is_some()
                && child.attribute("NormalCapFontFColor").is_some()
                && child.attribute("MouseInCapFontFColor").is_some()
                && child.attribute("MouseDownSound").is_some()
            {
                Some(parse_list_box_style(&child)?)
            } else {
                None
            };
            Ok(UiControl {
                name: child.tag_name().name().to_string(),
                rect: absolute_rect(&child, root)?,
                pictures: child
                    .attribute("NormalPic")
                    .map(|_| panel_pictures(&child, ""))
                    .transpose()?,
                enabled: child.attribute("Enabled").unwrap_or("1") != "0",
                visible: child
                    .ancestors()
                    .take_while(|ancestor| ancestor != &node)
                    .all(|ancestor| ancestor.attribute("Visible") != Some("0")),
                down_sound: child
                    .attribute("DownSound")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0),
                text: child
                    .attribute("CapText")
                    .map(|text| text.replace("\\n", "\n")),
                text_size: child
                    .attribute("CapFontSize")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(20.0),
                text_centered: child.attribute("ALignH") == Some("1"),
                text_color: child
                    .attribute("NormalCapFontFColor")
                    .map(|_| required_attr::<i32>(&child, "NormalCapFontFColor").map(argb_color))
                    .transpose()?,
                scrollbar,
                list_box,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(UiPanel {
        rect: absolute_rect(&node, root)?,
        picture: panel_picture_id(required_u32(&node, "NormalPic")?),
        controls,
    })
}

/// Parses PAL5 / PAL5Q's shared modal confirmation dialog (`/UI/AskBox{1280,1440}.xml`).
pub fn parse_ask_box(bytes: &[u8]) -> anyhow::Result<UiPanel> {
    let text = decode_gbk_xml(bytes, "AskBox")?;
    let doc = roxmltree::Document::parse(&text)?;
    let root = doc.root_element();
    let node = root
        .children()
        .find(|node| node.has_tag_name("Plane"))
        .ok_or_else(|| anyhow!("AskBox has no plane"))?;
    let panel = parse_ui_panel(node, &root)?;
    if ["LabelInfo", "ButtonOK", "ButtonCancel"]
        .iter()
        .any(|name| {
            !panel.controls.iter().any(|control| {
                control.name == *name && (*name == "LabelInfo" || control.pictures.is_some())
            })
        })
    {
        bail!("AskBox is missing a label or button");
    }
    Ok(panel)
}

pub fn local_rect(node: &roxmltree::Node) -> anyhow::Result<Rect> {
    Ok(Rect {
        x: required_f32(node, "Left")?,
        y: required_f32(node, "Top")?,
        width: required_f32(node, "Width")?,
        height: required_f32(node, "Height")?,
    })
}

pub fn absolute_rect(node: &roxmltree::Node, root: &roxmltree::Node) -> anyhow::Result<Rect> {
    let mut x = 0.0;
    let mut y = 0.0;
    let mut current = Some(*node);
    while let Some(candidate) = current {
        if candidate == *root {
            break;
        }
        x += candidate
            .attribute("Left")
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.0);
        y += candidate
            .attribute("Top")
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.0);
        current = candidate.parent();
    }
    Ok(Rect {
        x,
        y,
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

#[derive(Debug, Clone, PartialEq)]
pub struct SaveCardRow {
    pub rect: Rect,
    pub normal_picture: u32,
    pub hover_picture: u32,
    pub portraits: [Rect; 4],
    pub map_name: Rect,
    pub play_time: Rect,
    pub thumbnail: Rect,
    pub digit_high: Rect,
    pub digit_low: Rect,
    pub label_font_size: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SaveCardLayout {
    pub rows: Vec<SaveCardRow>,
    pub auto_normal_picture: u32,
    pub auto_hover_picture: u32,
    pub auto_label_rect: Rect,
    pub auto_label_picture: u32,
    pub digit_zero_picture: u32,
    pub scrollbar_rect: Rect,
    pub scrollbar: Scrollbar,
    pub scrollbar_sound: u32,
}

impl SaveCardLayout {
    pub fn picture_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        ids.extend([self.auto_normal_picture, self.auto_hover_picture]);
        for row in &self.rows {
            ids.extend([row.normal_picture, row.hover_picture]);
        }
        ids.extend(self.digit_zero_picture..self.digit_zero_picture + 10);
        ids.push(self.auto_label_picture);
        ids.extend(self.scrollbar.up.all());
        ids.extend(self.scrollbar.thumb.all());
        ids.extend(self.scrollbar.down.all());
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// Parses `PlaneSLContent` from PAL5Q's `/UI/OptionDlg{1280,1440}.xml`.
pub fn parse_save_cards_layout(bytes: &[u8]) -> anyhow::Result<SaveCardLayout> {
    let text = decode_gbk_xml(bytes, "OptionDlg")?;
    let doc = roxmltree::Document::parse(&text)?;
    let plane = doc
        .descendants()
        .find(|node| node.has_tag_name("PlaneSLContent"))
        .ok_or_else(|| anyhow!("OptionDlg has no PlaneSLContent"))?;

    let mut row_nodes: Vec<(usize, roxmltree::Node)> = plane
        .children()
        .filter(|node| node.is_element())
        .filter_map(|node| {
            let index = node
                .tag_name()
                .name()
                .strip_prefix("ButtonRow")?
                .parse::<usize>()
                .ok()?;
            Some((index, node))
        })
        .collect();
    row_nodes.sort_by_key(|(index, _)| *index);
    if row_nodes.is_empty() {
        bail!("PlaneSLContent has no ButtonRow controls");
    }

    fn find_child<'a, 'input>(
        parent: roxmltree::Node<'a, 'input>,
        name: &str,
    ) -> anyhow::Result<roxmltree::Node<'a, 'input>> {
        parent
            .children()
            .find(|child| child.has_tag_name(name))
            .ok_or_else(|| anyhow!("{} lacks {name}", parent.tag_name().name()))
    }

    let mut rows = Vec::with_capacity(row_nodes.len());
    let mut auto_label = None;
    let mut digit_zero = None;

    for (index, node) in row_nodes {
        let pictures = panel_pictures(&node, "")?;
        let portraits = [
            local_rect(&find_child(node, &format!("LabelCh{index}1"))?)?,
            local_rect(&find_child(node, &format!("LabelCh{index}2"))?)?,
            local_rect(&find_child(node, &format!("LabelCh{index}3"))?)?,
            local_rect(&find_child(node, &format!("LabelCh{index}4"))?)?,
        ];
        let map_node = find_child(node, &format!("LabelMapName{index}"))?;
        let time_node = find_child(node, &format!("LabelTime{index}"))?;
        let screen_node = find_child(node, &format!("LabelScreen{index}"))?;
        let high_node = find_child(node, &format!("LabelNumHigh{index}"))?;
        let low_node = find_child(node, &format!("LabelNumLow{index}"))?;

        if digit_zero.is_none()
            && let Ok(pic) = required_u32(&high_node, "NormalPic")
        {
            // Retail authors LabelNumHigh* with digit '1' (2532 -> UV 2531); digit '0' is one before it.
            digit_zero = Some(panel_picture_id(pic).saturating_sub(1));
        }
        if auto_label.is_none()
            && let Some(auto_node) = node
                .children()
                .find(|child| child.has_tag_name("LabelNumHigh5"))
        {
            auto_label = Some((
                local_rect(&auto_node)?,
                panel_picture_id(required_u32(&auto_node, "NormalPic")?),
            ));
        }

        rows.push(SaveCardRow {
            rect: local_rect(&node)?,
            normal_picture: pictures.normal,
            hover_picture: pictures.hover,
            portraits,
            map_name: local_rect(&map_node)?,
            play_time: local_rect(&time_node)?,
            thumbnail: local_rect(&screen_node)?,
            digit_high: local_rect(&high_node)?,
            digit_low: local_rect(&low_node)?,
            label_font_size: map_node
                .attribute("CapFontSize")
                .and_then(|value| value.parse().ok())
                .unwrap_or(20.0),
        });
    }

    let (auto_label_rect, auto_label_picture) =
        auto_label.ok_or_else(|| anyhow!("PlaneSLContent lacks LabelNumHigh5"))?;
    let digit_zero_picture =
        digit_zero.ok_or_else(|| anyhow!("PlaneSLContent lacks LabelNumHigh NormalPic"))?;
    let scrollbar_node = plane
        .children()
        .find(|child| child.attribute("Type") == Some("8"))
        .ok_or_else(|| anyhow!("PlaneSLContent lacks ScrollBar"))?;
    let scrollbar_sound = scrollbar_node
        .attribute("DownSound")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let first = &rows[0];

    Ok(SaveCardLayout {
        auto_normal_picture: first.normal_picture.saturating_sub(2),
        auto_hover_picture: first.normal_picture.saturating_sub(1),
        auto_label_rect,
        auto_label_picture,
        digit_zero_picture,
        scrollbar_rect: local_rect(&scrollbar_node)?,
        scrollbar: parse_scrollbar(&scrollbar_node)?,
        scrollbar_sound,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plane_sl_content_save_cards() {
        let xml = r#"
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
        let layout = parse_save_cards_layout(xml.as_bytes()).unwrap();
        assert_eq!(layout.rows.len(), 1);
        assert_eq!(layout.rows[0].rect.y, 13.0);
        assert_eq!(layout.rows[0].normal_picture, 2528);
        assert_eq!(layout.rows[0].hover_picture, 2529);
        assert_eq!(layout.auto_normal_picture, 2526);
        assert_eq!(layout.auto_hover_picture, 2527);
        assert_eq!(layout.auto_label_picture, 2777);
        assert_eq!(layout.digit_zero_picture, 2530);
        assert_eq!(layout.scrollbar_rect.x, 599.0);
        assert_eq!(layout.scrollbar.up.normal, 2315);
        assert_eq!(layout.scrollbar.thumb.normal, 2323);
        assert_eq!(layout.scrollbar.down.normal, 2319);
        assert_eq!(layout.scrollbar_sound, 1210);
    }
}
