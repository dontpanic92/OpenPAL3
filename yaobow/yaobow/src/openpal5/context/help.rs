use common::store_ext::StoreExt2;
use radiance::ui::UiRect;
use shared::GameType;

use super::Pal5ScriptContext;
use crate::openpal5::ui::xml::{LayoutVariant, local_rect, required_f32, required_u32};

struct HelpButton {
    rect: UiRect,
    pictures: [u32; 4],
    sound: Option<u32>,
}

struct HelpNavigation {
    previous: HelpButton,
    next: HelpButton,
    number: UiRect,
    font_size: f32,
}

struct HelpLayout {
    reference: [f32; 2],
    plane: UiRect,
    background: Option<u32>,
    picture: UiRect,
    close: HelpButton,
    navigation: Option<HelpNavigation>,
}

pub(super) struct HelpDialog {
    layout: HelpLayout,
    pictures: Vec<u32>,
    page: usize,
}

impl Pal5ScriptContext {
    pub(super) fn script_picture_modal_open(&self) -> bool {
        self.picture_dialog.is_some() || self.help_dialog.is_some()
    }

    pub fn ui_show_help_dialog(&mut self, argument: f64) {
        let Some(id) = super::title_arg(argument) else {
            log::warn!("PAL5: invalid ShowHelpDlg({argument})");
            return;
        };
        let id = id as f32 as i32;
        let prequel = self.game == GameType::PAL5Q;
        let vfs = self.asset_loader.vfs();
        let stem = if prequel { "HelpWindow" } else { "Help" };
        let [w, h] = self.ui.ui().io().display_size;
        let suffix = LayoutVariant::for_display(w, h).suffix();
        let layout = vfs
            .read_to_end(format!("/UI/{stem}{suffix}.xml"))
            .or_else(|_| vfs.read_to_end(format!("/UI/{stem}.xml")))
            .ok()
            .and_then(|raw| parse_layout(&raw, prequel));
        let Some(layout) = layout else {
            log::warn!("PAL5: unable to open ShowHelpDlg without valid {stem} layout");
            return;
        };
        let pictures = if prequel {
            vfs.read_to_end("/Config/Data/help.xml")
                .ok()
                .and_then(|raw| parse_topic(&raw, id))
        } else {
            u32::try_from(id)
                .ok()
                .filter(|&pic| pic != 0)
                .map(|pic| vec![pic])
        };
        let Some(pictures) = pictures else {
            log::warn!("PAL5: ShowHelpDlg could not resolve help ID {id}");
            return;
        };
        let factory = self.component_factory.as_ref();
        if self
            .ui_atlas
            .sprite_frame(vfs, factory, layout.close.pictures[0])
            .is_none()
        {
            log::warn!("PAL5: unable to open ShowHelpDlg({id}) without its return button");
            return;
        }
        if self
            .ui_atlas
            .sprite_frame(vfs, factory, pictures[0])
            .is_none()
        {
            log::warn!("PAL5: missing ShowHelpDlg picture {}", pictures[0]);
        }
        self.help_dialog = Some(HelpDialog {
            layout,
            pictures,
            page: 0,
        });
    }

    pub(super) fn update_help_dialog(&mut self) {
        let Some(dialog) = &mut self.help_dialog else {
            return;
        };
        let ui = self.ui.ui();
        let display = ui.io().display_size;
        let layout = &dialog.layout;
        let scale = (display[0] / layout.reference[0]).min(display[1] / layout.reference[1]);
        let origin = [
            ((display[0] - layout.plane.width * scale) * 0.5).trunc(),
            ((display[1] - layout.plane.height * scale) * 0.5).trunc(),
        ];
        let screen = |rect: UiRect| {
            (
                [origin[0] + rect.x * scale, origin[1] + rect.y * scale],
                [rect.width * scale, rect.height * scale],
            )
        };
        let vfs = self.asset_loader.vfs();
        let factory = self.component_factory.as_ref();
        let page_before = dialog.page;
        let mut close = false;
        let mut sound = None;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
        ui.window("pal5_script_help")
            .position([0.0, 0.0], imgui::Condition::Always)
            .size(display, imgui::Condition::Always)
            .draw_background(false)
            .no_decoration()
            .movable(false)
            .build(|| {
                let draw = ui.get_window_draw_list();
                let mut sprite = |pic, rect| {
                    self.ui_atlas
                        .draw(vfs, factory, &draw, pic, screen(rect), false)
                };
                if let Some(pic) = layout.background {
                    sprite(pic, layout.plane);
                }
                sprite(dialog.pictures[dialog.page], layout.picture);
                let mut button = |label, button: &HelpButton, enabled: bool| {
                    let (pos, size) = screen(button.rect);
                    ui.set_cursor_pos(pos);
                    let _disabled = ui.begin_disabled(!enabled);
                    let clicked = ui.invisible_button(label, size);
                    let state = if !enabled {
                        3
                    } else if ui.is_item_active() {
                        2
                    } else if ui.is_item_hovered() {
                        1
                    } else {
                        0
                    };
                    sprite(button.pictures[state], button.rect);
                    if clicked {
                        sound = button.sound;
                    }
                    clicked
                };
                if let Some(navigation) = &layout.navigation {
                    let page = dialog.page;
                    if button("##help_previous", &navigation.previous, page > 0) {
                        dialog.page -= 1;
                    }
                    if button(
                        "##help_next",
                        &navigation.next,
                        page + 1 < dialog.pictures.len(),
                    ) {
                        dialog.page += 1;
                    }
                    let text = (page + 1).to_string();
                    let ([x, y], [width, height]) = screen(navigation.number);
                    let _font =
                        radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                    super::ui::with_dialog_font(ui, |base| {
                        ui.set_window_font_scale(scale * navigation.font_size / base);
                        let [tw, th] = ui.calc_text_size(&text);
                        ui.set_cursor_pos([x + (width - tw) * 0.5, y + (height - th) * 0.5]);
                        ui.text(text);
                    });
                }
                close = button("##help_close", &layout.close, true);
            });
        if dialog.page != page_before {
            let picture = dialog.pictures[dialog.page];
            if self.ui_atlas.sprite_frame(vfs, factory, picture).is_none() {
                log::warn!("PAL5: missing ShowHelpDlg picture {picture}");
            }
        }
        if close {
            self.help_dialog = None;
        }
        if let Some(sound) = sound {
            self.global_play_sound(f64::from(sound), 100.0);
        }
    }
}

fn parse_layout(raw: &[u8], prequel: bool) -> Option<HelpLayout> {
    let (xml, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let find = |name| doc.descendants().find(|node| node.has_tag_name(name));
    let child = |name| {
        find("Plane")?
            .children()
            .find(|node| node.has_tag_name(name))
    };
    let control_rect = |name| local_rect(&child(name)?).ok();
    let mut plane = local_rect(&find("Plane")?).ok()?;
    plane.x = 0.0;
    plane.y = 0.0;
    let button = |name| {
        let node = child(name)?;
        let pic = |attr| required_u32(&node, attr).ok();
        Some(HelpButton {
            rect: local_rect(&node).ok()?,
            pictures: [
                pic("NormalPic")?,
                pic("MouseOnPic")?,
                pic("MouseDownPic")?,
                pic("DisablePic")?,
            ],
            sound: pic("DownSound"),
        })
    };
    let (reference, background, navigation) = if prequel {
        let root = local_rect(&find("Planedimian")?).ok()?;
        let back = required_u32(&find("Plane")?, "NormalPic").ok()?;
        let navigation = HelpNavigation {
            previous: button("ButtonLeft")?,
            next: button("ButtonRight")?,
            number: control_rect("LabelNomber")?,
            font_size: required_f32(&child("LabelNomber")?, "CapFontSize").ok()?,
        };
        ([root.width, root.height], Some(back), Some(navigation))
    } else {
        ([1024.0, 768.0], None, None)
    };
    Some(HelpLayout {
        reference,
        plane,
        background,
        picture: control_rect("LabelPicshow")?,
        close: button(if prequel {
            "ButtonReturn"
        } else {
            "Buttonreturn"
        })?,
        navigation,
    })
}

fn parse_topic(raw: &[u8], id: i32) -> Option<Vec<u32>> {
    let (xml, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let row = doc.root_element().children().find(|node| {
        node.has_tag_name("row") && node.attribute("id").and_then(|id| id.parse().ok()) == Some(id)
    })?;
    let count = row.attribute("数量")?.parse::<usize>().ok()?;
    if !(1..=8).contains(&count) {
        return None;
    }
    (1..=count)
        .map(|index| {
            let attr = format!("图片id{index}");
            row.attribute(attr.as_str())?
                .parse::<u32>()
                .ok()
                .filter(|&pic| pic != 0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_layout, parse_topic};

    #[test]
    fn help_topic_obeys_authored_count_and_picture_order() {
        let (xml, _, _) = encoding_rs::GBK.encode(
            r#"<data>
                <row id="5" 数量="2" 图片id1="4502" 图片id2="4514" 图片id3="4503"/>
                <row id="6" 数量="2" 图片id1="4503" 图片id2=""/>
            </data>"#,
        );
        assert_eq!(parse_topic(&xml, 5), Some(vec![4502, 4514]));
        assert_eq!(parse_topic(&xml, 6), None);
        assert_eq!(parse_topic(&xml, 4502), None);
    }

    #[test]
    fn help_layout_keeps_controls_relative_to_the_centered_plane() {
        let layout = parse_layout(
            br#"<Head><Planedimian Width="1440" Height="900">
                <Plane Left="298" Top="151" Width="800" Height="598" NormalPic="13136">
                    <LabelPicshow Width="800" Height="598"/>
                    <ButtonReturn Left="731" Top="544" Width="40" Height="40"
                                  NormalPic="2855" MouseOnPic="2856" MouseDownPic="2856" DisablePic="2855"/>
                    <ButtonLeft Left="320" Top="546" Width="38" Height="33"
                                NormalPic="12030" MouseOnPic="12031" MouseDownPic="12032" DisablePic="12033"/>
                    <ButtonRight Left="450" Top="546" Width="38" Height="33"
                                 NormalPic="12026" MouseOnPic="12027" MouseDownPic="12028" DisablePic="12029"/>
                    <LabelNomber Left="365" Top="546" Width="80" Height="35" CapFontSize="18"/>
                </Plane>
            </Planedimian></Head>"#,
            true,
        )
        .unwrap();
        assert_eq!([layout.plane.x, layout.plane.y], [0.0, 0.0]);
        assert_eq!([layout.close.rect.x, layout.close.rect.y], [731.0, 544.0]);
        assert_eq!(layout.navigation.unwrap().next.pictures[3], 12029);
    }
}
