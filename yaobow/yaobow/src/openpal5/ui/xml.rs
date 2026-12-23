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
