//! Generic OIRAMLOOK XML UI primitives and attribute parsers for PAL5 / PAL5Q
//! menus and in-game overlays.

use anyhow::anyhow;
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
