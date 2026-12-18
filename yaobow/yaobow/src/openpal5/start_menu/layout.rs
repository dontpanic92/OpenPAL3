use anyhow::{anyhow, bail};
use encoding::{DecoderTrap, Encoding};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Dlc,
    NewGame,
    LoadGame,
    CgReplay,
    History,
    Info,
    Quit,
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct MenuButton {
    pub action: MenuAction,
    pub rect: Rect,
    pub pictures: PictureStates,
    pub enabled: bool,
    pub down_sound: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuLayout {
    pub width: f32,
    pub height: f32,
    pub buttons: Vec<MenuButton>,
    pub panels: Vec<MenuPanel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Dlc,
    Load,
    CgReplay,
    History,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuPanel {
    pub kind: PanelKind,
    pub rect: Rect,
    pub picture: u32,
    pub controls: Vec<PanelControl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelControl {
    pub name: String,
    pub rect: Rect,
    pub pictures: Option<PictureStates>,
    pub enabled: bool,
    pub visible: bool,
    pub closes_panel: bool,
    pub down_sound: u32,
    pub cg_movie: Option<i32>,
    pub text: Option<String>,
    pub text_size: f32,
}

impl MenuLayout {
    pub fn for_display(display_width: f32, display_height: f32) -> LayoutVariant {
        if display_width / display_height >= 1.5 {
            LayoutVariant::Widescreen
        } else {
            LayoutVariant::Standard
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutVariant {
    Standard,
    Widescreen,
}

impl LayoutVariant {
    pub fn path(self) -> &'static str {
        match self {
            Self::Standard => "/UI/StartMenuDlg1280.xml",
            Self::Widescreen => "/UI/StartMenuDlg1440.xml",
        }
    }
}

pub fn parse_layout(bytes: &[u8]) -> anyhow::Result<MenuLayout> {
    let text = encoding::all::GBK
        .decode(bytes, DecoderTrap::Replace)
        .map_err(|_| anyhow!("StartMenuDlg is not valid GBK"))?;
    let doc = roxmltree::Document::parse(&text)?;
    let root = doc
        .root_element()
        .descendants()
        .filter(|node| node.is_element())
        .find(|node| {
            node.attribute("Width").is_some()
                && node.attribute("Height").is_some()
                && node.attribute("ID").is_some()
        })
        .ok_or_else(|| anyhow!("StartMenuDlg has no canvas root"))?;
    let width = required_f32(&root, "Width")?;
    let height = required_f32(&root, "Height")?;

    let mut buttons = Vec::with_capacity(7);
    for node in doc.descendants().filter(|node| node.is_element()) {
        let Some(action) = action_for_tag(node.tag_name().name()) else {
            continue;
        };
        let hover = match (action, required_u32(&node, "MouseOnPic")?) {
            // The 1280 XML drops the leading 2; the native callback uses 2722.
            (MenuAction::NewGame, 722) => 2722,
            (_, id) => id,
        };
        buttons.push(MenuButton {
            action,
            rect: Rect {
                x: required_f32(&node, "Left")?,
                y: required_f32(&node, "Top")?,
                width: required_f32(&node, "Width")?,
                height: required_f32(&node, "Height")?,
            },
            pictures: PictureStates {
                normal: required_u32(&node, "NormalPic")?,
                hover,
                down: required_u32(&node, "MouseDownPic")?,
                disabled: required_u32(&node, "DisablePic")?,
            },
            enabled: node.attribute("Enabled").unwrap_or("1") != "0",
            down_sound: node
                .attribute("DownSound")
                .unwrap_or("0")
                .parse()
                .map_err(|_| anyhow!("invalid DownSound on {}", node.tag_name().name()))?,
        });
    }

    sort_in_original_order(&mut buttons);
    if !(6..=7).contains(&buttons.len()) {
        bail!(
            "StartMenuDlg contains {} root actions, expected 6 (retail) or 7 (DLC)",
            buttons.len()
        );
    }
    let panels = doc
        .descendants()
        .filter(|node| node.is_element())
        .filter_map(|node| panel_kind(node.tag_name().name()).map(|kind| (node, kind)))
        .map(|(node, kind)| parse_panel(node, kind, &root))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(MenuLayout {
        width,
        height,
        buttons,
        panels,
    })
}

fn parse_panel(
    node: roxmltree::Node,
    kind: PanelKind,
    root: &roxmltree::Node,
) -> anyhow::Result<MenuPanel> {
    let controls = node
        .descendants()
        .filter(|child| child != &node && child.is_element())
        .filter(|child| child.attribute("Width").is_some() && child.attribute("Height").is_some())
        .map(|child| {
            let pictures = if child.attribute("NormalPic").is_some() {
                Some(PictureStates {
                    normal: required_u32(&child, "NormalPic")?,
                    hover: child
                        .attribute("MouseOnPic")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(required_u32(&child, "NormalPic")?),
                    down: child
                        .attribute("MouseDownPic")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(required_u32(&child, "NormalPic")?),
                    disabled: child
                        .attribute("DisablePic")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(required_u32(&child, "NormalPic")?),
                })
            } else {
                None
            };
            Ok(PanelControl {
                name: child.tag_name().name().to_string(),
                rect: absolute_rect(&child, root)?,
                pictures,
                enabled: child.attribute("Enabled").unwrap_or("1") != "0",
                visible: child.attribute("Visible").unwrap_or("1") != "0",
                closes_panel: is_panel_close_control(child.tag_name().name()),
                down_sound: child
                    .attribute("DownSound")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0),
                cg_movie: cg_movie_for_control(child.tag_name().name()),
                text: child.attribute("CapText").map(str::to_string),
                text_size: child
                    .attribute("CapFontSize")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(20.0),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(MenuPanel {
        kind,
        rect: absolute_rect(&node, root)?,
        picture: required_u32(&node, "NormalPic")?,
        controls,
    })
}

fn absolute_rect(node: &roxmltree::Node, root: &roxmltree::Node) -> anyhow::Result<Rect> {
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

fn panel_kind(tag: &str) -> Option<PanelKind> {
    match tag {
        "PlaneDLC" => Some(PanelKind::Dlc),
        "PlaneLoad" => Some(PanelKind::Load),
        "PlaneCg" => Some(PanelKind::CgReplay),
        "PlaneHistory" => Some(PanelKind::History),
        "PlaneInfo" => Some(PanelKind::Info),
        _ => None,
    }
}

fn is_panel_close_control(tag: &str) -> bool {
    matches!(
        tag,
        "ButtonDLCReturn0"
            | "ButtonLoadReturn"
            | "ButtonCgReturn"
            | "ButtonHistoryReturn"
            | "ButtonInfoReturn"
    )
}

fn cg_movie_for_control(tag: &str) -> Option<i32> {
    tag.strip_prefix("ButtonCg")?
        .parse::<i32>()
        .ok()
        .filter(|id| (1..=10).contains(id))
}

fn action_for_tag(tag: &str) -> Option<MenuAction> {
    match tag {
        "ButtonDLC" => Some(MenuAction::Dlc),
        "ButtonNewGame" => Some(MenuAction::NewGame),
        "ButtonLoadGame" => Some(MenuAction::LoadGame),
        "ButtonCgReplay" => Some(MenuAction::CgReplay),
        "ButtonHistory" => Some(MenuAction::History),
        "ButtonInfo" => Some(MenuAction::Info),
        "ButtonQuitGame" => Some(MenuAction::Quit),
        _ => None,
    }
}

fn sort_in_original_order(buttons: &mut [MenuButton]) {
    buttons.sort_by_key(|button| match button.action {
        MenuAction::Dlc => 0,
        MenuAction::NewGame => 1,
        MenuAction::LoadGame => 2,
        MenuAction::CgReplay => 3,
        MenuAction::History => 4,
        MenuAction::Info => 5,
        MenuAction::Quit => 6,
    });
}

fn required_f32(node: &roxmltree::Node, attribute: &str) -> anyhow::Result<f32> {
    node.attribute(attribute)
        .ok_or_else(|| anyhow!("{} lacks {attribute}", node.tag_name().name()))
        .and_then(|value| {
            value
                .parse()
                .map_err(|_| anyhow!("invalid {attribute} on {}", node.tag_name().name()))
        })
}

fn required_u32(node: &roxmltree::Node, attribute: &str) -> anyhow::Result<u32> {
    node.attribute(attribute)
        .ok_or_else(|| anyhow!("{} lacks {attribute}", node.tag_name().name()))
        .and_then(|value| {
            value
                .parse()
                .map_err(|_| anyhow!("invalid {attribute} on {}", node.tag_name().name()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(tag: &str, x: u32) -> String {
        format!(
            r#"<{tag} ID="0" Left="{x}" Top="393" Width="128" Height="512" NormalPic="1" MouseOnPic="2" MouseDownPic="3" DisablePic="4" Enabled="1" DownSound="1046" />"#
        )
    }

    #[test]
    fn parses_and_sorts_root_buttons() {
        let xml = format!(
            r#"<Head><Plane ID="0" Width="1440" Height="900" Left="0" Top="0">{}</Plane></Head>"#,
            [
                control("ButtonQuitGame", 1162),
                control("ButtonNewGame", 778),
                control("ButtonDLC", 703),
                control("ButtonInfo", 1084),
                control("ButtonCgReplay", 930),
                control("ButtonLoadGame", 853),
                control("ButtonHistory", 1010),
            ]
            .concat()
        );
        let layout = parse_layout(xml.as_bytes()).unwrap();
        assert_eq!((layout.width, layout.height), (1440.0, 900.0));
        let actions: Vec<_> = layout.buttons.iter().map(|button| button.action).collect();
        assert_eq!(
            actions,
            [
                MenuAction::Dlc,
                MenuAction::NewGame,
                MenuAction::LoadGame,
                MenuAction::CgReplay,
                MenuAction::History,
                MenuAction::Info,
                MenuAction::Quit,
            ]
        );
        assert_eq!(layout.buttons[1].rect.x, 778.0);
        assert_eq!(layout.buttons[1].pictures.hover, 2);
        assert_eq!(layout.buttons[1].down_sound, 1046);
        assert!(layout.panels.is_empty());
    }

    #[test]
    fn selects_original_layout_files_by_aspect() {
        assert_eq!(
            MenuLayout::for_display(1280.0, 1024.0),
            LayoutVariant::Standard
        );
        assert_eq!(
            MenuLayout::for_display(1440.0, 900.0),
            LayoutVariant::Widescreen
        );
    }

    #[test]
    fn maps_cg_controls_to_movie_ids() {
        assert_eq!(cg_movie_for_control("ButtonCg1"), Some(1));
        assert_eq!(cg_movie_for_control("ButtonCg10"), Some(10));
        assert_eq!(cg_movie_for_control("ButtonCg11"), None);
        assert_eq!(cg_movie_for_control("ButtonCgReturn"), None);
    }

    #[test]
    fn parses_panel_art_close_control_and_gbk_text() {
        let xml = [
            r#"<Head><Plane ID="0" Width="1280" Height="1024">"#,
            &(
                [
                    "ButtonDLC",
                    "ButtonNewGame",
                    "ButtonLoadGame",
                    "ButtonCgReplay",
                    "ButtonHistory",
                    "ButtonInfo",
                    "ButtonQuitGame",
                ]
                .iter()
                .map(|tag| control(tag, 0))
                .collect::<String>()
            ),
            r#"<PlaneHistory Left="240" Top="291" Width="801" Height="441" NormalPic="2624">
                <Edit0 Left="42" Top="90" Width="664" Height="287" CapText="仙剑" CapFontSize="22"/>
                <ButtonHistoryReturn Left="738" Top="8" Width="24" Height="20"
                  NormalPic="2376" MouseOnPic="2377" MouseDownPic="2377" DisablePic="2376" Enabled="1"/>
            </PlaneHistory></Plane></Head>"#,
        ]
        .concat();
        let mut bytes = xml.as_bytes().to_vec();
        let start = bytes
            .windows("仙剑".len())
            .position(|window| window == "仙剑".as_bytes())
            .unwrap();
        bytes.splice(
            start..start + "仙剑".len(),
            encoding::all::GBK
                .encode("仙剑", encoding::EncoderTrap::Strict)
                .unwrap(),
        );
        let layout = parse_layout(&bytes).unwrap();
        let panel = &layout.panels[0];
        assert_eq!(panel.kind, PanelKind::History);
        assert_eq!(
            panel.rect,
            Rect {
                x: 240.0,
                y: 291.0,
                width: 801.0,
                height: 441.0
            }
        );
        assert_eq!(panel.controls[0].text.as_deref(), Some("仙剑"));
        assert_eq!(panel.controls[0].rect.x, 282.0);
        assert!(panel.controls[1].closes_panel);
        assert_eq!(panel.controls[1].down_sound, 0);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn parses_installed_pal5_layouts() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        for name in ["StartMenuDlg1280.xml", "StartMenuDlg1440.xml"] {
            let bytes = std::fs::read(std::path::Path::new(&root).join("UI").join(name)).unwrap();
            let layout = parse_layout(&bytes).unwrap();
            assert_eq!(layout.buttons.len(), 7);
            assert_eq!(layout.panels.len(), 5);
        }
    }
}
