use anyhow::{anyhow, bail};

use crate::openpal5::dialogs::ask_box::AskBoxDialog;
use crate::openpal5::dialogs::save_load::SaveLoadDialog;
use crate::openpal5::ui::tree::UiTree;
pub use crate::openpal5::ui::xml::{
    LayoutVariant, PictureStates, Rect, Scrollbar, panel_picture_id,
};
use crate::openpal5::ui::xml::{decode_gbk_xml, required_f32, required_u32};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Dlc,
    NewGame,
    LoadGame,
    CgReplay,
    History,
    Music,
    Info,
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuButton {
    pub action: MenuAction,
    pub rect: Rect,
    pub pictures: PictureStates,
    pub enabled: bool,
    pub down_sound: u32,
}

#[derive(Clone)]
pub struct MenuLayout {
    pub width: f32,
    pub height: f32,
    pub buttons: Vec<MenuButton>,
    pub panels: Vec<MenuPanel>,
    pub save_load: Option<SaveLoadDialog>,
    pub ask_box: Option<AskBoxDialog>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Dlc,
    Load,
    CgReplay,
    History,
    Info,
    Music,
}

#[derive(Clone)]
pub struct MenuPanel {
    pub kind: PanelKind,
    pub tree: UiTree,
}

impl MenuLayout {
    pub fn for_display(display_width: f32, display_height: f32) -> LayoutVariant {
        LayoutVariant::for_display(display_width, display_height)
    }
}

pub fn menu_layout_path(variant: LayoutVariant) -> &'static str {
    match variant {
        LayoutVariant::Standard => "/UI/StartMenuDlg1280.xml",
        LayoutVariant::Widescreen => "/UI/StartMenuDlg1440.xml",
    }
}

pub fn music_layout_path(variant: LayoutVariant) -> &'static str {
    match variant {
        LayoutVariant::Standard => "/UI/MusicDlg1280.xml",
        LayoutVariant::Widescreen => "/UI/MusicDlg1440.xml",
    }
}

pub fn option_layout_path(variant: LayoutVariant) -> &'static str {
    match variant {
        LayoutVariant::Standard => "/UI/OptionDlg1280.xml",
        LayoutVariant::Widescreen => "/UI/OptionDlg1440.xml",
    }
}

pub fn parse_layout(bytes: &[u8]) -> anyhow::Result<MenuLayout> {
    let text = decode_gbk_xml(bytes, "StartMenuDlg")?;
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

    let mut buttons = Vec::new();
    for node in root.children().filter(|node| node.is_element()) {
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
    for action in [
        MenuAction::NewGame,
        MenuAction::LoadGame,
        MenuAction::CgReplay,
        MenuAction::History,
        MenuAction::Info,
        MenuAction::Quit,
    ] {
        if buttons
            .iter()
            .filter(|button| button.action == action)
            .count()
            != 1
        {
            bail!("StartMenuDlg must contain exactly one {action:?} control");
        }
    }
    let panels = doc
        .descendants()
        .filter(|node| node.is_element())
        .filter_map(|node| panel_kind(node.tag_name().name()).map(|kind| (node, kind)))
        .map(|(node, kind)| {
            let mut tree = UiTree::from_xml_node(node)?;
            // Backing plates are drawn behind panel content even when listed later in XML.
            let children = &mut tree.root_mut().children;
            let mut backing = Vec::new();
            let mut foreground = Vec::with_capacity(children.len());
            for child in children.drain(..) {
                if matches!(
                    child.name.as_str(),
                    "Label" | "Label0" | "Label1" | "Plane1" | "Plane2"
                ) && child.pictures.is_some()
                    && child.children.is_empty()
                {
                    backing.push(child);
                } else {
                    foreground.push(child);
                }
            }
            backing.extend(foreground);
            *children = backing;
            Ok(MenuPanel { kind, tree })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(MenuLayout {
        width,
        height,
        buttons,
        panels,
        save_load: None,
        ask_box: None,
    })
}

pub fn parse_music_panel(bytes: &[u8]) -> anyhow::Result<MenuPanel> {
    let tree = UiTree::parse_subtree(bytes, "Planemusic")?;
    Ok(MenuPanel {
        kind: PanelKind::Music,
        tree,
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

pub fn is_panel_close_control(tag: &str) -> bool {
    matches!(
        tag,
        "ButtonDLCReturn0"
            | "ButtonLoadReturn"
            | "ButtonCgReturn"
            | "ButtonHistoryReturn"
            | "ButtonInfoReturn"
    )
}

pub fn cg_movie_for_control(tag: &str) -> Option<i32> {
    tag.strip_prefix("ButtonCg")?
        .parse::<i32>()
        .ok()
        .filter(|id| (1..=10).contains(id))
        .map(|id| id - 1)
}

fn action_for_tag(tag: &str) -> Option<MenuAction> {
    match tag {
        "ButtonDLC" => Some(MenuAction::Dlc),
        "ButtonNewGame" => Some(MenuAction::NewGame),
        "ButtonLoadGame" => Some(MenuAction::LoadGame),
        "ButtonCgReplay" => Some(MenuAction::CgReplay),
        "ButtonHistory" => Some(MenuAction::History),
        "ButtonMusic" => Some(MenuAction::Music),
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
        MenuAction::Music => 5,
        MenuAction::Info => 6,
        MenuAction::Quit => 7,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding::Encoding;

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
        assert_eq!(cg_movie_for_control("ButtonCg1"), Some(0));
        assert_eq!(cg_movie_for_control("ButtonCg10"), Some(9));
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
                <Edit0 Left="42" Top="90" Width="664" Height="287" CapText="仙剑\nSecond line" CapFontSize="22">
                  <VScroll Width="30" Height="309" Type="8" SideSize="30" MidSize="30"
                    Btn0NormalPic="2316" Btn1NormalPic="2324" Btn2NormalPic="2320"/>
                </Edit0>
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
        let root = panel.tree.root();
        assert_eq!(
            root.local_rect,
            Rect {
                x: 240.0,
                y: 291.0,
                width: 801.0,
                height: 441.0
            }
        );
        assert_eq!(root.pictures.unwrap().normal, 2623);
        let edit = panel.tree.find("Edit0").unwrap();
        assert_eq!(edit.caption.as_deref(), Some("仙剑\nSecond line"));
        assert_eq!(root.local_rect.x + edit.local_rect.x, 282.0);
        let vscroll = panel.tree.find("Edit0/VScroll").unwrap();
        let crate::openpal5::ui::tree::ControlKind::ScrollBar { style, .. } = &vscroll.kind else {
            panic!("VScroll should parse as ScrollBar");
        };
        assert_eq!(style.thumb.normal, 2323);
        let close = panel.tree.find("ButtonHistoryReturn").unwrap();
        assert!(is_panel_close_control(&close.name));
        assert_eq!(close.pictures.unwrap().hover, 2376);
    }
}
